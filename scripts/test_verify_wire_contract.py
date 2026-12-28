import hashlib
import json
import math
from pathlib import Path
import struct
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

# Keep sibling script imports available under python -m unittest scripts/...
if __package__:
    sys.path.insert(0, str(Path(__file__).resolve().parent))

import verify_wire_contract as wire
from verify_wire_contract import (
    SlowStats, binding_payment,
    BUFF_DEFS_CLEARED_BY_DEATH,
    ActionBoosts, HERO_MOVE_SPEED_OFFSET, HERO_RANKS_OFFSET, HERO_TEMPLATE_NAMES,
    OP_ACTOR_DEAD, OP_ACTOR_DEATH, OP_ACTOR_RESPAWN, OP_DESTROY_ENTITY,
    RiverBoosts, WalkSlows, absorb_damage, buff_lifecycle_check, live_vgr_records, verify_replay, vgr_records,
)


class FoldBindingTests(unittest.TestCase):
    def test_ion_edge_damage_requires_the_warning_and_separate_lethal_basic(self):
        # Baron C +5840/+6048/+6256/+6336/+6416/+6488. Independent
        # 040D/041E fields from the Fold FF77FF7C overlap.
        caster = bytearray(hero(261, 1500, 1, 17))
        struct.pack_into(">I", caster, 574, 2)
        struct.pack_into(">f", caster, 218, 261.3636474609375)
        lane = bytearray(122)
        struct.pack_into(">III", lane, 0, 289, 0, 5585)
        struct.pack_into(">f", lane, 36, 391.800048828125)
        struct.pack_into(">IB", lane, 112, 0xffffffff, 55)
        child = bytearray(122)
        struct.pack_into(">III3f", child, 0, 264, 0, 40203, 1., 0., 2.)
        struct.pack_into(">I", child, 112, 1500)
        rows = [(93, wire.binary32(t), op, bytes(body)) for t, op, body in [
            (930., 0x3f3, caster), (930., 0x3f2, lane),
            (936.5, 0x416, struct.pack(">I3fB", 1500, 1., 0., 2., 3)),
            (936.5, 0x3f2, child),
            (936.5, 0x43e, bytes.fromhex("00009d0b000005dc3d33000063ea0252")),
            (936.5, 0x428, bytes.fromhex("000005dc845ebd9c428c00000100")),
            (937.8, 0x445, bytes.fromhex("00009d0b000063ea")),
            (937.8, 0x40b, bytes.fromhex("00009d0b0000")),
            (939.2, 0x42e, struct.pack(">Iff", 5585, 4., 2.)),
            (939.5, 0x40d, bytes.fromhex("000019d736e83e1600000000000a1111370000000000")),
            (939.5, 0x41e, bytes.fromhex("000015d1000005dcc3acd745000a0100000000000000")),
            (939.95, 0x41e, bytes.fromhex("000015d1000005dcc238791800050000000000000000")),
            (939.95, 0x430, bytes.fromhex("000015d1000005dc000000000000")),
        ]]

        def valid(records):
            return wire.fold_ion_impact(records, 9, 1500, 5585, -345.6817932128906, rows[-1][1])

        self.assertTrue(valid(rows))
        for j, offset in enumerate((218, 36, 16, 115, 8, 5, 7, 3, 4, 16, 8, 8, 7)):
            ci, t, op, b = rows[j]
            changed = bytearray(b)
            changed[offset] ^= 1
            self.assertFalse(valid(rows[:j] + [(ci, t, op, bytes(changed))] + rows[j+1:]), j)
        for j in (2, 6, 8, 10, 11):
            ci, t, op, b = rows[j]
            self.assertFalse(valid(rows[:j] + [(ci, t-.05, op, b)] + rows[j+1:]), j)

    def test_supernova_requires_the_formed_star_six_tick_contact_and_separate_basic(self):
        # 8033dd36 #4885..88, #5733..40, #5870..75. Overlay the
        # independent homing shot and payment from #3992 and #4126.
        at = wire.binary32(4.3)
        paid = wire.binary32(4.55)
        raw = [
            (1., 0x3f2, "0000017bc860f103000011d0402b17c63d192e1f40bd827f"),
            (1., 0x43e, "000011d0000005debc00000011d1020e"),
            (1., 0x43e, "000011d0000005de4900000011d30210"),
            (1., 0x43e, "000011d0000005de38cc000011d40212"),
            (4., 0x416, "000005de400f03443bca73bd40c52d6c00"),
            (4., 0x3f2, "0000017bc860f1030000121f400f03443d192e1f40c52d6c"),
            (4., 0x43e, "0000121f000005debc0000001220020e"),
            (4., 0x43e, "0000121f000005de4900000012220210"),
            (4., 0x43e, "000011d0000005de3666000012230213"),
            (4., 0x43e, "000011d0000005de38cc000012240026"),
            (at, 0x40d, "000011654620047c0000000000101212150000000000"),
            (at, 0x41e, "000005e1000005dec3709f1a000a0100000000000000"),
            (at, 0x43f, "000005e1000005de3c000000123c02140001403c825b000000000000000000000000"),
            (paid, 0x41e, "000005e1000005dec2cc295f00050100000000000000"),
        ]
        fixture = [(0, t, op, bytes.fromhex(body)) for t, op, body in raw]
        damage = struct.unpack_from(">f", fixture[11][3], 8)[0]

        def confirms(rows):
            return wire.fold_supernova(rows, 10, 1502, 1505, damage, paid)

        self.assertTrue(confirms(fixture))
        for index, offset in [(0, 3), (0, 12), (1, 7), (2, 9), (3, 15), (4, 16),
                              (5, 14), (6, 3), (7, 7), (8, 3), (8, 9), (8, 15),
                              (9, 15), (10, 13), (10, 14), (11, 11), (11, 14),
                              (12, 3), (12, 15), (12, 17), (12, 33), (13, 13)]:
            with self.subTest(index=index, offset=offset):
                rows = fixture.copy()
                ci, t, op, body = rows[index]
                changed = bytearray(body)
                changed[offset] ^= 1
                rows[index] = ci, t, op, bytes(changed)
                self.assertFalse(confirms(rows))
        for index in (4, 8, 12, 13):
            rows = fixture.copy()
            ci, t, op, body = rows[index]
            rows[index] = ci, wire.binary32(t + .05), op, body
            self.assertFalse(confirms(rows))
        self.assertFalse(confirms(fixture[:-1]))
        self.assertFalse(confirms(fixture[:12] + fixture[11:]))
        self.assertFalse(confirms(fixture[:13] + fixture[12:]))

    def test_phinn_gust_crossing_seek_needs_intact_cast_contact_and_build(self):
        # R7 +967. Retail 8454884c #5552..56 establishes the slow/hit pair.
        for change in ("", "rank", "victim", "debit", "late", "direction", "damage",
                       "contact", "chunk", "purchase", "timing"):
            caster = bytearray(hero(926, 1501, 2, 18))
            struct.pack_into(">f", caster, 158, 240.)
            struct.pack_into(">I", caster, 566, 5 - (change == "rank"))
            struct.pack_into(">II", caster, 350, 1, 496)
            victim = bytearray(hero(279 + (change == "victim"), 1500, 1, 17))
            struct.pack_into(">3f", victim, 202, 70.4600067, 115., 0.)
            at = wire.binary32(959.9 if change == "timing" else 959.95)
            t = wire.binary32(960.55)
            shot = bytearray.fromhex("000015b9b3858017c16d158e3be7a8f84122c646bf4016913f293a64bf4016913f293a640000000000e21212")
            if change == "direction":
                shot[20] ^= 128
            rows = [
                (0, at, 0x42e, bytes.fromhex("000005ddc16d158e4122c646")),
                (0, at, 0x416, bytes.fromhex("000005ddc1b071813be7a8f8418465d700")),
                (0, at, 0x428, bytes.fromhex("000005dd6caed08840e666660100")),
                (1, 960., 0x3f3, bytes(victim)),
                (1, 960.25, 0x40f, bytes(shot)),
                (1, t, 0x40d, bytes.fromhex("000015bcec4de3f10000000000de1212110000000000")),
                (1, t, 0x43e, bytes.fromhex("000005dc000005dd4100000047030023")),
                (1, t, 0x41e, bytes.fromhex("000005dc000005ddc3b9bb67000a0100000000000000")),
                (1, 961., 0x41e, bytes.fromhex("000005dc000005ddc318f4af00050100000000000000")),
                (2 + (change == "chunk"), 970. + (change == "late"), 0x3f3, bytes(caster)),
            ]
            if change == "debit":
                rows[2] = (0, at, 0x428, rows[2][3][:8] + bytes(6))
            if change == "purchase":
                rows.insert(-1, (1, 966., wire.OP_ITEM_GRANT, struct.pack(">I10x", 1501)))
            landing = wire.LandingEvidence({}, wire.simulation_tick, 20)
            pos = (-20.257333755493164, 16.533451080322266 + (change == "contact"))
            landing.gust_contacts[1501, 1500, 19211] = (pos, 2.5)
            damage = struct.unpack_from(">f", rows[7][3], 8)[0] + (change == "damage")
            self.assertEqual(wire.fold_hero_gust_hit(rows, 5, 1501, 1500, damage, landing, 961.),
                             not change, change)

    def test_ribbon_on_a_stopping_miner_requires_the_whole_first_sweep(self):
        from verify_wire_contract import binary32, ribbon_landing

        # Fold R9 +877, chunk 28. Compare the interleaved resource
        # before the directional end with 8454884c #18408..10.
        packets = [
            (280.55, 0x416, "000005e1420a60653be7a8f84209c45c00"),
            (280.80, 0x42e, "00000bd04209ab0a4208c4f1"),
            (280.80, 0x40f, "00000c8d3e3270a0420c29ee0000000042046fa5bea2c01c3f72b8e4"
                            "bea2c01c3f72b8e441400000004c1616"),
            (280.85, 0x3fb, "00000bd04209ab0a3be7a8f84208c4f1000000000000"),
            (280.85, 0x3fa, "00000bd0000005df4209ab0a3be7a8f84208c4f10000"),
            (280.85, 0x415, "000005e100000bd006"),
            (280.85, 0x40d, "00000c8e2bd51ff70000000000441616350000000000"),
            (280.85, 0x43e, "00000bd0000005e13c00000028de0061"),
            (280.85, 0x41e, "000007d700000beec148000000050400000000000000"),
            (280.85, 0x41e, "00000bd0000005e1c2ad999a000a0100000000000000"),
            (280.85, 0x41d, "00000bcf41900000000001000000"),
            (280.85, 0x410, "00000c8d420b66a13f0000004206b62e01"),
        ]
        rows = [(28, binary32(t), op, bytes.fromhex(body)) for t, op, body in packets]
        templates = {3024: 361, 3023: 361, 2007: 371, 3054: 287}
        self.assertTrue(ribbon_landing(rows, 9, 22, templates))
        for actor in templates:
            self.assertFalse(ribbon_landing(rows, 9, 22, {**templates, actor: 281}))
        for i, offsets in [(0, [3, 4, 16]), (1, [3, 7]), (2, [3, 7, 20, 36, 41, 42]),
                           (3, [3, 7, 16]), (4, [3, 11]), (7, [3, 7, 8, 15]),
                           (8, [3, 7, 13, 14]), (9, [3, 7, 13, 14]), (10, [3, 8, 10]),
                           (11, [3, 15, 16])]:
            ci, t, op, body = rows[i]
            for offset in offsets:
                changed = rows.copy()
                bad = bytearray(body)
                bad[offset] ^= 1
                changed[i] = ci, t, op, bad
                self.assertFalse(ribbon_landing(changed, 9, 22, templates), (i, offset))
            changed = rows.copy()
            changed[i] = ci, t - .05, op, body
            self.assertFalse(ribbon_landing(changed, 9, 22, templates), i)

    def test_ribbon_requires_the_aimed_victim_root_and_exact_first_step_detonation(self):
        from verify_wire_contract import binary32, ribbon_landing

        # Fold R9 +401. As in retail 8454884c #18244 and #18302..03,
        # match the directional ID across the crystal hit and detonation.
        rows = [
            (50, 503.6, 0x42e, bytes.fromhex("0000107d420bebea4205cd15")),
            (50, 504.05, 0x416, bytes.fromhex("000005e1420bebea3be7a8f84205cd1500")),
            (50, 504.3, 0x40f, bytes.fromhex("000011c53e3270a0420b4b980000000042014f14"
                                            "3e0d631b3f7d8c4c3e0d631b3f7d8c4c41400000004c1616")),
            (50, 504.35, 0x40d, bytes.fromhex("000011c72bd51ff70000000000441616420000000000")),
            (50, 504.35, 0x43e, bytes.fromhex("0000107d000005e13c00000036e20061")),
            (50, 504.35, 0x41e, bytes.fromhex("0000107d000005e1c2cd199a000a0100000000000000")),
            (50, 504.35, 0x410, bytes.fromhex("000011c5420ba06d3f0000004203af9801")),
        ]
        rows = [(ci, binary32(t), op, b) for ci, t, op, b in rows]
        self.assertTrue(ribbon_landing(rows, 5, 22))
        self.assertFalse(ribbon_landing(rows, 5, 21))
        for i, offsets in [(0, [3, 7]), (1, [3, 7, 16]), (2, [3, 7, 8, 20, 36, 41, 42, 43]),
                           (3, [3]), (4, [3, 7, 8, 15]), (5, [3, 7, 13, 14]), (6, [3, 7, 15, 16])]:
            for offset in offsets:
                changed = rows.copy()
                ci, t, op, body = rows[i]
                bad = bytearray(body)
                bad[offset] ^= 2 if i == 3 else 1
                changed[i] = ci, t, op, bad
                self.assertFalse(ribbon_landing(changed, 5, 22), (i, offset))
        for i in (1, 2, 4, 6):
            changed = rows.copy()
            ci, t, op, body = rows[i]
            changed[i] = ci, t - .05, op, body
            self.assertFalse(ribbon_landing(changed, 5, 22), i)

    def test_shin_slow_requires_matching_caster_rank_and_timer(self):
        body = bytearray(HERO_RANKS_OFFSET + 12)
        for rank, duration, strength in [(1, 3., .3), (4, 3., .375), (5, 3.5, .4)]:
            struct.pack_into(">3I", body, HERO_RANKS_OFFSET, 1, rank, 1)
            stats = SlowStats(body)
            self.assertEqual(stats.strength(1357, b"", 927, duration), strength)
            self.assertIsNone(stats.strength(1357, b"", 926, duration))
            self.assertIsNone(stats.strength(1357, b"", 927, 1.))

    def test_binding_mark_pays_only_the_adjacent_crystal_hit(self):
        hit = (100, 1003.15, 0x041e, struct.pack(">IIfHBB", 1505, 1502, -169.13, 10, 1, 0))
        leech = (100, 1003.15, 0x041e, struct.pack(">IIfHBB", 1502, 1502, 25.45, 5, 0, 0))
        mark = (100, 1003.15, 0x043e, bytes.fromhex("000005e1000005de44000000504003f5"))
        self.assertTrue(binding_payment([hit, leech, mark], 0))
        self.assertTrue(binding_payment([hit, mark], 0))
        for tail in [[leech], [hit, mark], [leech, leech, mark], [(101, *mark[1:])],
                     [(100, 1003.2, *mark[2:])]]:
            self.assertFalse(binding_payment([hit, *tail], 0))
        for index in [3, 7, 8, 15]:
            bad = bytearray(mark[3])
            bad[index] ^= 1
            self.assertFalse(binding_payment([hit, (*mark[:3], bad)], 0))


class RecordingClock(unittest.TestCase):
    def test_only_complete_host_streams_require_ordered_tick_labels(self):
        def raw(*times):
            return b"".join(struct.pack(">fIH", t, 2, 0xFFFF) for t in times)

        local = raw(1.25, 1.25, 7.5)
        self.assertEqual(live_vgr_records(local, "local", 1.25), list(vgr_records(local)))
        for partial in [b"", local[:-1], local + b"\0", local + struct.pack(">fI", 8, 1)]:
            with self.assertRaisesRegex(ValueError, "incomplete reference chunk"):
                live_vgr_records(partial, "local")
        for times in [(0.55,), (1.25, 1.20), (1.25, 1.26), (float("inf"),), (float("nan"),)]:
            with self.subTest(times=times), self.assertRaisesRegex(ValueError, "invalid frame time"):
                live_vgr_records(raw(*times), "local", 1.0)
            self.assertEqual(len(list(vgr_records(raw(*times) + b"\0"))), len(times))


def hero(template, actor, team, slot):
    body = bytearray(750)
    struct.pack_into(">IIII", body, 0, template, 0, actor, team)
    body[745] = slot
    return bytes(body)


class CrossingPaymentTests(unittest.TestCase):
    def check_mutations(self, rows, check, changes):
        self.assertTrue(check(rows))
        for index, offsets in changes:
            for offset in offsets:
                with self.subTest(index=index, offset=offset):
                    changed = rows.copy()
                    ci, t, op, body = rows[index]
                    bad = bytearray(body)
                    bad[offset] ^= 1
                    changed[index] = ci, t, op, bytes(bad)
                    self.assertFalse(check(changed))

    @staticmethod
    def packets(*rows):
        return [(int(t // 10), wire.binary32(t), op, bytes.fromhex(b)) for t, op, b in rows]

    def test_fold_ribbon_edge_requires_matching_aim_root_and_later_basic(self):
        # Fold R9 +1513, chunk 55. The first tip is 1.379 units from Leo.
        caster = bytearray(hero(281, 1505, 2, 22))
        target = bytearray(hero(913, 1504, 1, 21))
        struct.pack_into(">I", caster, 566, 3)
        struct.pack_into(">f", caster, 158, 130.)
        struct.pack_into(">ff", target, 202, 45.459007, 16.363636)
        rows = [(55, 550., 0x03F3, bytes(b)) for b in (caster, target)] + self.packets(
            (551.30, 0x042E, "000005e042478038402a767e"),
            (551.55, 0x0416, "000005e1424780383be7a8f8402a767e00"),
            (551.80, 0x0428, "000005e1b66b221b4149999a0100"),
            (551.80, 0x041D, "000005e1442f0000020101000000"),
            (551.80, 0x040F, "0000123f3e3270a0424b6c2200000000408c3e80befda2c9bf5e617bbefda2c9bf5e617b41400000004c1616"),
            (551.85, 0x0415, "000005e1000005e010"),
            (551.85, 0x042E, "000005e1424b6c22408c3e80"),
            (551.85, 0x043E, "000005e1000005e140660000372d003d000000000000"),
            (551.85, 0x040D, "000012402bd51ff70000000000441616150000000000"),
            (551.85, 0x043E, "000005e0000005e13c000000372e0061"),
            (551.85, 0x041E, "000005e0000005e1c3350ffb000a0100000000000000"),
            (551.85, 0x0410, "0000123f424a3bc53f0000004077219401"),
            (551.95, 0x03F8, "16425149f840afc9fc"),
            (551.95, 0x042E, "000005e042478038402a767e"),
            (552.00, 0x040D, "000012411813fa9a0000000000700d0d380000000000"),
            (552.00, 0x041E, "000005e0000005e1c2d357ad00050100000000000000"),
        )

        def check(sample):
            return wire.ribbon_landing(sample, 12, 22, {1504: 913, 1505: 281}, hero=True)

        self.check_mutations(rows, check, [
            (0, [158, 569]), (1, [202]), (2, [4]), (3, [6, 16]), (4, [7, 11]),
            (6, [3, 20, 41]), (7, [7]), (8, [4]), (9, [15]), (10, [3, 16]),
            (11, [7, 9, 15]), (12, [9, 14]), (13, [3, 7, 16]), (15, [4]), (17, [13]),
        ])
        self.assertFalse(check(rows[:-1]))

    def test_rise_glimmershot_requires_ghostwing_and_three_separate_payments(self):
        # Rise f277ef7f, chunk 100. Native Kestrel A +1816/2104/2240/2552.
        caster = bytearray(hero(267, 1504, 1, 16))
        enemy = bytearray(hero(276, 1505, 2, 21))
        struct.pack_into(">I", caster, 566, 5)
        struct.pack_into(">ff", caster, 214, 130., 165.)
        struct.pack_into(">f", enemy, 190, 70.46)
        struct.pack_into(">f", enemy, 202, 51.819992)
        rows = [(100, 1000., 0x03F3, bytes(b)) for b in (caster, enemy)] + self.packets(
            (1005.75, 0x0430, "0000280b000005e0000000000000"),
            (1005.75, 0x043E, "0000280b0000280b40660000be1f003d000000000000"),
            (1005.75, 0x041D, "000005dc43200000060001000000"),
            (1005.75, 0x041D, "000005de43200000060001000000"),
            (1005.75, 0x041D, "000005e043200000060001000000"),
            (1005.75, 0x041D, "000005e243200000060001000000"),
            (1005.75, 0x041D, "000005e443200000060001000000"),
            (1007.30, 0x041D, "000005e0c2480000020001000000"),
            (1007.30, 0x0416, "000005e0401840ae0000000041f82dc4000000000000"),
            (1007.75, 0x0428, "000005e0648cc8784019999a0100"),
            (1007.75, 0x040F, "00002a2f3e3270a040442eb80000000042012724bef40e16bf610b8bbef40e16bf610b8b00000000003410100000"),
            (1007.80, 0x0415, "000005e0000005e1080000000000"),
            (1007.80, 0x040D, "00002a30005dd10c42b5d168004f7a7a6d0000000000"),
            (1007.80, 0x040D, "00002a31bf31a0f80000000000321010150000000000"),
            (1007.80, 0x043E, "000005e1ffffffff45000000bed500bb000000000000"),
            (1007.80, 0x041E, "000005e1000005e0c360fabf00050000000000000000"),
            (1007.80, 0x043E, "000005e1ffffffff45000000bed600bb000000000000"),
            (1007.80, 0x041E, "000005e1000005e0c324ab30000a0100000000000000"),
            (1007.80, 0x0410, "00002a2f4005cbc53f00000041f5ae6a010000000000"),
            (1007.95, 0x041E, "000005e1000005e0c358539000050000000000000000"),
        )

        def check(sample):
            return wire.rise_glimmershot(sample, 15, 1504, 1505, -164.668701171875,
                                         wire.binary32(1007.95), {0x280b: 331})

        self.check_mutations(rows, check, [
            (0, [569, 214]), (1, [190, 202]), (2, [3]), (3, [15]), (6, [4]),
            (9, [7]), (10, [5, 16]), (11, [7, 11]), (12, [3, 7, 20, 41, 43]),
            (15, [3, 13, 16]), (17, [9, 14]), (19, [10, 14]), (20, [3, 4, 16]), (21, [9, 14]),
        ])
        self.assertFalse(check(rows + rows[-1:]))
        self.assertFalse(check(rows[:20] + rows[20:21] + rows[20:]))

    def test_vain_turret_needs_both_barrier_debits_and_guarded_capped_payments(self):
        # Fold d0f36fff, chunk 95. Two shots hit only shield. The
        # last projectile is already in flight when Joule levels.
        def opener(change):
            e = wire.TurretEvidence()
            e.grace.add(1504)
            for actor, base, extra in [(1500, 47.300018, 144.090912), (1502, 94.100006, 55.),
                                       (1504, 88.190033, 65.)]:
                e.armor[actor].append((950., 11, base, extra, 0.))
            e.levels[1502].append(958. if change == "level" else 959.)
            e.armor[1502].append((960., 12, 100.01, 55., 0.))
            e.shield_losses[1500] = [(953., 102.954468 + (change == "first")), (953.5, 13.727234)]
            e.shield_losses[1502] = [(956.65, 270.975494 + (change == "fourth"))]
            e.guards[1502] = [(956.55, 958.35), (958.30, 958.9 if change == "guard" else 960.10)]
            e.allied_guards[1502] = [(1504, window) for window in e.guards[1502]]
            shots = [(wire.binary32(t), pid, target) for t, pid, target in [
                (952.8, 6927, 1500), (953.8, 6936, 1502), (954.8, 6943, 1504),
                (956.35, 6947, 1502), (957.35, 6949, 1502), (958.35, 6955, 1502)]]
            for t, _, actor in shots:
                e.windups[2012][round(t*20)-6] = actor
            hits = [(954., 1502, 146.778397), (955.1, 1504, 245.270325 + (change == "grace")),
                    (957.85, 1502, 121.938972), (959.05, 1502, 121.938972 + (change == "peak"))]
            e.weapon_impacts = {(2012, actor, t) for t, actor, _ in hits}
            return e.plated_guard_switch(
                2012, 1502, [(t, v) for t, a, v in hits if a == 1502],
                shots[1:] if change == "shot" else shots, hits, [955.] if change == "reset" else [],
                {1500: 924, 1502: 253, 1504: 406},
            )

        self.assertAlmostEqual(opener(None), 90.32517, places=4)
        for change in ("first", "fourth", "guard", "level", "grace", "peak", "shot", "reset"):
            self.assertIsNone(opener(change), change)

    def test_fold_rank_four_gust_against_phinn_binds_origin_and_second_pulse(self):
        # Fold 7ffb6f76, chunk 52. Kindred 35 and Karas A +1504/+1808.
        caster = bytearray(hero(926, 1501, 2, 18))
        enemy = bytearray(hero(279, 1500, 1, 17))
        struct.pack_into(">f", caster, 158, 226.363632)
        struct.pack_into(">5I", caster, 350, 4, 465, 490, 510, 462)
        struct.pack_into(">I", caster, 566, 4)
        struct.pack_into(">ff", enemy, 202, 52.275993, 40.)
        rows = [(52, 520., 0x03F3, bytes(b)) for b in (caster, enemy)] + self.packets(
            (528.70, 0x0416, "000005ddc0ab20ca3be7a8f84087781000"),
            (528.70, 0x0428, "000005dd6caed08840e1999a0100"),
            (528.80, 0x042E, "000005dcc0ab20ca40877810"),
            (529.00, 0x040F, "00001128b3858017bf3b430a3be7a8f8407da9a5bf7f90403d6f18dabf7f90403d6f18da0000000000e21212"),
            (529.20, 0x0415, "000005dd000005dc09"),
            (529.20, 0x042E, "000005ddbf3b430a407da9a5"),
            (529.20, 0x043E, "000005dd000005dd40660000360e003d000000000000"),
            (529.20, 0x040D, "0000112933a4ce950000000000de1212110000000000"),
            (529.20, 0x043E, "000005dc000005dd40800000360f0023"),
            (529.20, 0x041E, "000005dc000005ddc385f682000a0100000000000000"),
            (529.50, 0x041E, "000005dc000005ddc3095f1300050100000000000000"),
        )

        def check(sample):
            data = b"".join(frame(t, op, b) for _, t, op, b in sample)
            result = replay_chunks(data, source="manifest:standard_bots_solo")
            return result["checks"]["no_premature_0ms_ranged_bonus"]["pass"]

        self.check_mutations(rows, check, [
            (0, [158, 365, 569]), (1, [202]), (2, [4]), (3, [7, 11]), (4, [4]),
            (5, [20, 41]), (7, [4]), (10, [9, 15]), (11, [9]), (12, [14]),
        ])

    def test_shimmer_host_death_requires_the_four_grants_and_exact_orbit_end(self):
        # ARAL ff8a37e1 +1513. Compare retail #38480..87 and #38569..77.
        rows = self.packets(
            (260.70, 0x043E, "000005dc000005dc3d9900005156033f"),
            (260.70, 0x040D, "00000b9a3e3270a000000000007e101012"),
            (260.70, 0x043E, "000005dc000005dcbc00000051570342"),
            (260.70, 0x041E, "000005dc000005dc44a0fa2e00050000000000000000"),
            (260.70, 0x0406, "000005dc0000000000000000000005de00000000c1c394373d192e1f40534064"),
            (260.70, 0x042E, "000005dcc1fb2df0407e5748"),
            (260.70, 0x043E, "000005dc000005dcbc0000005158001b"),
            (260.70, 0x043E, "000005dc000005dcbc00000051590332"),
            (260.70, 0x043E, "000005dc000005dc40660000515a0334"),
            (260.85, 0x0445, "000005dc00005156"),
            (260.85, 0x0428, "000005dc5db5e8d7420400000100"),
            (260.85, 0x0445, "000005dc00005157"),
            (260.85, 0x0407, "000005dcc1bf33303d192e1f40591e80"),
            (260.85, 0x0445, "000005dc00005158"),
            (260.85, 0x0445, "000005dc00005159"),
            (260.85, 0x043E, "000005dc000005dc4066000051640334"),
            (260.85, 0x043E, "000005dc000005de3e0000005165003e000000000000"),
            (260.85, 0x043E, "000005de000005dc3e0000005166003e000000000000"),
            (260.85, 0x041E, "000005de000005dcc30c7951004a0100000000000000"),
            (260.85, 0x043E, "000005de000005dc3c0000005167033e"),
            (260.85, 0x0430, "000005de000005dc000000000000"),
            (261.25, 0x042E, "000005dcc1bf333040591e80"),
        )

        def check(sample):
            return wire.WeaponAbilityEvidence.fallen_host_anchor(
                sample, len(sample)-1, 1500, wire.binary32(260.7), {1500, 1502})

        self.check_mutations(rows, check, [
            (0, [13, 15]), (2, [13, 15]), (4, [15]), (6, [15]), (7, [15]),
            (9, [7]), (10, [7, 12]), (11, [7]), (12, [4, 15]), (13, [7]), (14, [7]),
            (18, [3, 7, 13]), (20, [3, 7]), (21, [4, 11]),
        ])
        self.assertFalse(check(rows[:20] + rows[21:]))

    def test_spitfire_burn_after_goop_explosion(self):
        # Blitz 20261526. Skaarf A +1888/+2096, B +3000/+3064.
        caster = bytearray(hero(255, 1503, 2, 20))
        struct.pack_into(">II", caster, 566, 5, 4)
        struct.pack_into(">f", caster, 158, 180.)
        struct.pack_into(">f", caster, 294, 11.)
        rows = [(10, 100., 0x03F3, bytes(caster))] + self.packets(
            (102.20, 0x040F,
             "0000093a3e3270a0c11841113be7a8f83ff7070dbf800000379b4443bf78e8733e6f5bf50000000000681414"),
            (102.60, 0x0416, "000005dfc18d3f2e3be7a8f84089804101"),
            (102.70, 0x0428, "000005df5099652940d800000100"),
            (102.70, 0x041E, "000005dc000005dfc39fc4fc000a0100000000000000"),
            (102.70, 0x043E, "000005dc000005df44000000211101ed"),
            (102.70, 0x041D, "000005e042c80000030101000000"),
            (102.70, 0x0410, "0000093ac18485323f6835b84067f93101"),
            (102.95, 0x03F2, "0000017709eaf99f00009c44c18d3f2e3be7a8f840898041"),
            (102.95, 0x043E, "00009c44000005dfbc000000211b01eb"),
            (103.05, 0x040D, "0000093d4620047c0000000000681414110000000000"),
            (103.05, 0x043E, "00009c44000005dfbc000000212001ec"),
            (103.05, 0x043E, "00009c44000005df4500000021210027"),
            (103.05, 0x0445, "00009c440000211b"),
            (103.05, 0x041E, "000005dc000005dfc358daa7000a0100000000000000"),
            (103.05, 0x043E, "000005dc000005df36660000212201e8"),
            (103.20, 0x041E, "000005dc000005dfc19f6e8300100100000000000000"),
            (103.25, 0x041E, "000005dc000005dfc1edcbe1000a0100000000000000"),
            (103.25, 0x043F, "000005dc000005df44000000212701ed000000000000000000000000000000000000"),
            (103.25, 0x043E, "000005dc000005df36660000212801e9"),
            (103.40, 0x041E, "000005dc000005dfc2a471c700050000000000000000"),
        )

        def check(r):
            return wire.SkaarfBurns.blitz_ignition(
                r, 10, 1503, 1500, -216.85411071777344, wire.binary32(103.4))

        self.check_mutations(rows, check, [
            (0, [569, 573, 158, 294]), (1, [3, 7, 8, 28, 41, 42]), (2, [4, 16]),
            (3, [7, 9]), (4, [7, 8, 13]), (5, [3, 7, 8, 15]), (6, [4, 8]), (7, [3, 4, 16]),
            (8, [3, 11, 12]), (9, [15]), (13, [7]), (14, [8]), (16, [8, 13]), (17, [8, 14]),
            (18, [15]), (19, [15]), (20, [13]),
        ])

    def wand_rows(self, actor, slot, template, target, destination, t):
        caster = bytearray(hero(276, actor, 1, slot))
        struct.pack_into(">I", caster, 566, 5)
        lane = bytearray(122)
        struct.pack_into(">III", lane, 0, template, 0, target)
        lane[116] = destination
        return [(t//10, t, 0x03F3, bytes(caster)), (t//10, t, 0x03F2, bytes(lane))]

    def test_empowered_wand_requires_both_terminals_and_two_prior_pulses(self):
        # Fold R10. Samuel A_Empowered +3728/+3792.
        rows = self.wand_rows(1502, 19, 288, 4114, 76, 870) + self.packets(
            (873.90, 0x0416, "000005dec0a7856d3be7a8f840afc53202"),
            (873.95, 0x0428, "000005de81077edd3fc000000100"),
            (873.95, 0x040F,
             "0000137d3e3270a0c14c1e1e0000000040b4bdbf3f7ff208bca922553f7ff208bca9225541f0000000631313"),
            (874.00, 0x0410, "0000137dc1341f6d3f00000040b3c00c01"),
            (874.15, 0x041E, "00001012000005dec1480000000a0100000000000000"),
            (874.65, 0x041E, "00001012000005dec1480000000a0100000000000000"),
            (874.95, 0x040F,
             "000013823e3270a0c14c1e1e0000000040b4bdbf3f7ff208bca922553f7ff208bca9225541f0000000631313"),
            (875.00, 0x040D, "000013837c33646200000000005f13134c0000000000"),
            (875.00, 0x041E, "00001012000005dec31d8000000a0100000000000000"),
            (875.00, 0x0410, "00001382c1341f6d3f00000040b3c00c01"),
            (875.15, 0x041E, "00001012000005dec1480000000a0100000000000000"),
            (875.20, 0x041E, "00001012000005dec3d7ffff00050000000000000000"),
        )

        def check(r):
            return wire.second_wand_lane_hit(r, 9, 1502, 4114, -157.5, wire.binary32(875.2), 288)

        self.check_mutations(rows, check, [
            (0, [569, 158, 745]), (1, [3, 11, 116]), (2, [4, 16]), (3, [7, 8]),
            (4, [3, 4, 20, 36, 41, 42]), (5, [3, 4, 16]), (6, [7, 8]), (7, [7, 8]),
            (8, [3, 28, 41, 43]), (9, [14, 16]), (10, [7, 8, 13]), (11, [3, 4, 16]),
            (12, [8, 14]), (13, [7, 13, 14]),
        ])

    def test_normal_wand_requires_range_miss_and_separate_minion_payment(self):
        # Rise. Samuel A +2424/+2568/+2720/+2800.
        rows = self.wand_rows(1505, 21, 336, 8967, 65, 790) + self.packets(
            (796.50, 0x0416, "000005e1c1be8c7100000000424dd914010000000000"),
            (796.55, 0x0428, "000005e181077edd404000000100"),
            (796.55, 0x040F,
             "000024843e3270a0c147825f000000004256501ebf7ba98cbe3bb4b4bf7ba98cbe3bb4b441f00000006215150000"),
            (796.90, 0x0410, "00002484c1b2662b3f000000424efb0f010000000000"),
            (797.55, 0x040F,
             "0000248b3e3270a0c14c447500000000425627a4bf7ba98dbe3bb49bbf7ba98dbe3bb49b41f00000006215150000"),
            (797.60, 0x040D, "0000248d45f6bf5800000000005f1515410000000000"),
            (797.60, 0x041E, "00002307000005e1c3130000000a0100000000000000"),
            (797.60, 0x0410, "0000248bc163dc5a3f00000042550e15010000000000"),
            (797.70, 0x041E, "00002307000005e1c3964ccc00050000000000000000"),
        )

        def check(r):
            return wire.second_wand_lane_hit(r, 7, 1505, 8967, -147., wire.binary32(797.7), 336)

        self.check_mutations(rows, check, [
            (0, [569, 158]), (1, [3, 116]), (2, [4, 16]), (3, [7, 8]), (4, [3, 8, 20, 41]),
            (5, [3, 4, 16]), (6, [3, 8, 20, 41]), (7, [14, 16]), (8, [7, 8, 14]),
            (9, [3, 4, 16]), (10, [7, 13, 14]),
        ])

    def test_ribbon_requires_prior_aim_checkpoint_and_miner_stop(self):
        # Fold R9. Malene A1 +1496/+1808/+2016/+2080/+2152.
        caster = bytearray(hero(281, 1505, 2, 22))
        struct.pack_into(">I", caster, 566, 2)
        struct.pack_into(">III", caster, 350, 2, 462, 512)
        rows = self.packets(
            (309.95, 0x0416, "000005e1420cc0ed3be7a8f8420cc85300"),
            (310.15, 0x042E, "00000bc6420cbe64420c9471"),
            (310.20, 0x0428, "000005e1b66b221b417000000100"),
            (310.20, 0x040F,
             "00000dd83e3270a0420c71bd000000004205da513d36a78e3f7fbece3d36a78e3f7fbece41400000004c1616"),
            (310.25, 0x03FB, "00000bc6420cbd0c3be7a8f8420c81fd000000000000"),
            (310.25, 0x03FA, "00000bc6000005df420cbd0c3be7a8f8420c81fd0000"),
            (310.25, 0x0415, "000005e100000bc606"),
            (310.25, 0x042E, "000005e1420c71bd4205da51"),
            (310.25, 0x040D, "00000dd92bd51ff70000000000441616390000000000"),
            (310.25, 0x043E, "00000bc6000005e13c0000002bd60061"),
            (310.25, 0x041E, "00000bc6000005e1c2834000000a0100000000000000"),
            (310.25, 0x0410, "00000dd8420c8d233f0000004208401b01"),
        )
        rows[1:1] = [(31, 310., 0x03F3, bytes(caster)), (31, 310., 0x0470, b"")]

        def check(r):
            return wire.ribbon_landing(r, 12, 22, {3014: 361})

        self.check_mutations(rows, check, [
            (0, [4, 16]), (1, [569, 357, 361, 745]), (3, [4]), (4, [7, 8]), (5, [3, 8, 20, 41, 42]),
            (6, [3, 4, 16]), (7, [3, 8]), (8, [7, 8]), (9, [4]), (10, [13, 14]),
            (11, [7, 8, 15]), (12, [7, 8, 14]), (13, [3, 4, 16]),
        ])
        rows[2] = (31, 310., 0x0471, b"")
        self.assertFalse(check(rows))

    def test_gust_requires_phinn_contact_and_unchanged_next_build(self):
        # Fold R7. Karas A +1504/+1672/+1808, Broken Myth +912.
        victim = bytearray(hero(279, 1500, 1, 17))
        struct.pack_into(">3f", victim, 202, 61.367996, 70., 0.)
        caster = bytearray(hero(926, 1501, 2, 18))
        struct.pack_into(">I", caster, 566, 5)
        struct.pack_into(">f", caster, 158, 240.)
        struct.pack_into(">6I", caster, 350, 5, 465, 490, 496, 511, 470)
        rows = [(78, 780., 0x03F3, bytes(victim))] + self.packets(
            (788.20, 0x0416, "000005dd428b389e3dab55be3fe5688c00"),
            (788.20, 0x0428, "000005dd6caed08840e666660100"),
            (788.50, 0x040F,
             "00001546b3858017428c28763d3532544092bb77be295f67bf7c7950be295f67bf7c79500000000000e21212"),
            (788.60, 0x0415, "000005dd000005dc08"),
            (788.60, 0x042E, "000005dd428c28764092bb77"),
            (788.60, 0x040D, "00001547ec4de3f10000000000de1212110000000000"),
            (788.60, 0x041E, "000005dc000005ddc3c6c006000a0100000000000000"),
            (788.70, 0x041E, "000005dc000005ddc3384edb00050100000000000000"),
            (788.75, 0x03FB, "000005dc428dc71c3df22c1840541f9a000000000000"),
            (788.75, 0x03FA, "000005dc000005df428dc71c3df22c1840541f9a0000"),
            (788.75, 0x042E, "000005dc428dc71c40541f9a"),
        )
        rows.append((79, 790., 0x03F3, bytes(caster)))

        def check(r):
            return wire.phinn_gust(r, 6, 1501, 1500, -397.50018310546875, wire.binary32(788.7))

        self.check_mutations(rows, check, [
            (0, [3, 202, 206, 745]), (1, [4, 16]), (2, [7, 8]), (3, [4, 20, 41, 42]),
            (4, [7, 8]), (5, [4]), (6, [14, 16]), (7, [7, 8, 14]), (8, [3, 13, 14]),
            (9, [4, 16]), (10, [8]), (11, [3, 4]), (12, [3, 158, 365, 569, 745]),
        ])
        rows.insert(-1, (78, 789., 0x043D, struct.pack(">III", 1501, 470, 40100)))
        self.assertFalse(check(rows))

    def test_mixed_ammunition_requires_three_independent_cycles(self):
        # Petal C +4992/+5064, Silvernail A +3000/+3216 and Viola A.
        heroes = {1501: {"template": 246}, 1504: {"template": 432}, 1505: {"template": 924}}
        rows = [
            (0, 1., 0x0416, struct.pack(">I3fB", 1505, 1., 0., 1., 0)),
            (0, 1., 0x0428, struct.pack(">IIfB", 1505, 385504777, .3, 1)),
            (0, 1., 0x0429, struct.pack(">IIIB", 1505, 0, 1, 1)),
            (0, 2., 0x0415, struct.pack(">IIB", 1501, 0xffffffff, 2)),
            (0, 2.15, 0x0428, struct.pack(">IIfB", 1501, 0xba69e7ac, .4, 1)),
            (0, 2.15, 0x0429, struct.pack(">IIIB", 1501, 2, 2, 1)),
            (0, 3., 0x0416, struct.pack(">I3fB", 1504, 1., 0., 1., 2)),
            (0, 3., 0x0428, struct.pack(">IIfB", 1504, 0x5f70e4bf, .5, 1)),
            (0, 3., 0x0429, struct.pack(">IIIB", 1504, 2, 1, 1)),
            (0, 4., 0x0429, struct.pack(">IIIB", 1505, 0, 2, 1)),
            (1, 10., 0x0429, struct.pack(">IIIB", 1504, 2, 2, 1)),
            (3, 32.15, 0x0429, struct.pack(">IIIB", 1501, 2, 3, 1)),
            (3, 33., 0x03F1, b""),
        ]

        rows = [(ci, wire.binary32(t), op, b) for ci, t, op, b in rows]

        def check(r):
            return wire.verified_mixed_charges(r, heroes)

        self.check_mutations(rows, check, [
            (0, [16]), (1, [7, 8]), (2, [7, 11, 12]), (3, [7, 8]), (4, [7, 8, 12]),
            (5, [3, 7, 11, 12]), (6, [16]), (7, [7, 8, 12]), (8, [7, 11, 12]),
            (9, [11]), (10, [7, 11]), (11, [7, 11]),
        ])
        self.assertFalse(check(rows[:-1]))
        for index in (9, 10, 11):
            changed = rows.copy()
            changed[index] = (0, 4.5 if index != 9 else 2., *rows[index][2:])
            self.assertFalse(check(changed))

    def test_split_wands_need_both_terminals_and_the_minion_payment(self):
        # Blitz 79f67f77. Samuel A +2072/+2720/+2800. The second wand
        # starts at a different point and hits a different target.
        caster = bytearray(hero(276, 1502, 1, 19))
        struct.pack_into(">I", caster, 566, 5)
        enemy = bytearray(hero(275, 1505, 2, 22))
        struct.pack_into(">ff", enemy, 202, 75.00599670410156, 70.)
        lane = struct.pack(">I4xI100xIB", 289, 2362, 0xffffffff, 59)
        rows = [(18, 180., 0x3f3, bytes(caster)), (18, 180., 0x3f3, bytes(enemy)), (18, 180., 0x3f2, lane)]
        rows += [(18, wire.binary32(t), op, bytes.fromhex(body)) for t, op, body in [
            (185.4, 0x0416, "000005de416c7b1c3be7a8f840ad436401"),
            (185.45, 0x0428, "000005de81077edd404000000100"),
            (185.45, 0x040f, "00000a443e3270a0415f62460000000040a6b1e93f784ff33e790fea3f784ff33e790fea41f0000000621313"),
            (185.5, 0x041e, "000005e1000005dec2ab6ca4000a0100000000000000"),
            (185.5, 0x0410, "00000a444176a9c53f00000040b25ea801"),
            (186.4, 0x042e, "000005de4137682240a3fda0"),
            (186.4, 0x042e, "0000093a41750a3d40d00000"),
            (186.45, 0x040f, "00000a4a3e3270a0413768220000000040a3fda03f784ff33e790fea3f784ff33e790fea41f0000000621313"),
            (186.55, 0x040d, "00000a4c45f6bf5800000000005f13133b0000000000"),
            (186.55, 0x041e, "0000093a000005dec3130000000a0100000000000000"),
            (186.55, 0x0410, "00000a4a4165f7203f00000040bb571e01"),
            (186.8, 0x041e, "0000093a000005dec3e2b33300050000000000000000"),
        ]]

        def check(records):
            return wire.blitz_second_wand(records, 11, 1502, 2362, -147., wire.binary32(186.8))

        self.check_mutations(rows, check, [
            (0, [569, 745]), (1, [11, 15, 202, 206, 210]), (2, [3, 11, 115, 116]),
            (3, [3, 5, 16]), (4, [7, 8, 12]), (5, [3, 7, 20, 41]), (6, [3, 7, 8, 13]),
            (7, [3, 5, 16]), (8, [6]), (9, [4]), (10, [3, 9, 28, 36, 43]),
            (11, [13, 15, 16]), (12, [3, 8, 14]), (13, [3, 4, 8, 16]), (14, [3, 7, 13, 14]),
        ])
        for j in (3, 5, 7, 10, 13, 14):
            changed = rows.copy()
            ci, t, op, body = rows[j]
            changed[j] = ci, wire.binary32(t-.05), op, body
            self.assertFalse(check(changed), j)

    def test_gust_crossing_requires_the_dash_both_lane_hits_and_the_terminal(self):
        # Blitz d47a6f7d. Karas A +1504/+1808, Broken Myth +912.
        caster = bytearray(hero(926, 1500, 1, 17))
        struct.pack_into(">f", caster, 158, 285.)
        struct.pack_into(">II", caster, 350, 1, 496)
        struct.pack_into(">I", caster, 566, 5)
        victim = bytearray(hero(260, 1505, 2, 22))
        struct.pack_into(">ff", victim, 202, 60.00700378417969, 20.)
        rows = [(16, 160., 0x3f3, bytes(caster))]
        rows += [(16, wire.binary32(t), op, bytes.fromhex(body)) for t, op, body in [
            (166.25, 0x042e, "000005dcc0977dac400ce041"),
            (166.25, 0x042e, "000005e14088fcb6404c147c"),
            (166.25, 0x0416, "000005dc4088fcb63be7a8f8404c147c00"),
            (166.25, 0x0428, "000005dc6caed08840c000000100"),
            (166.25, 0x040f, "00000a76b3858017c0977dac00000000400ce0413f7e7a453ddf04d13f7e7a453ddf04d141b0000000e21111"),
            (166.35, 0x0403, "000005e1415e675ec02859523be7a8f8401d22dc0000"),
            (166.4, 0x043e, "000009ba000005dc4100000024ad0023"),
            (166.4, 0x041e, "000009ba000005dcc3dd3333000a0100000000000000"),
            (166.55, 0x040d, "00000a78ec4de3f10000000000de1111160000000000"),
            (166.55, 0x043e, "000005e1000005dc4100000024b20023"),
            (166.55, 0x043e, "000009c0000005dc4100000024b30023"),
            (166.55, 0x041e, "000005e1000005dcc3eec075000a0100000000000000"),
            (166.55, 0x041e, "000009c0000005dcc3dd3333000a0100000000000000"),
            (166.75, 0x0410, "00000a7640a69b283f000000405291c201"),
            (166.85, 0x042e, "000005e1c0285952401d22dc"),
            (166.9, 0x041e, "000005e1000005dcc367f3af00050100000000000000"),
        ]]
        rows.append((17, 170., 0x3f3, bytes(victim)))
        templates = {1500: 926, 1505: 260, 2490: 288, 2496: 287}

        def check(records):
            return wire.blitz_gust_crossing(records, 9, 1500, 1505, -477.5035705566406,
                                            wire.binary32(166.9), templates)

        self.check_mutations(rows, check, [
            (0, [3, 158, 357, 569]), (1, [3, 7]), (2, [3, 7]), (3, [3, 6, 16]),
            (4, [7, 8, 12]), (5, [3, 7, 8, 20, 36, 41, 42]), (6, [3, 4, 8]),
            (7, [7, 8, 15]), (8, [3, 8, 14]), (9, [13, 14, 16]), (10, [3, 7, 8, 15]),
            (11, [3, 7, 8, 15]), (12, [3, 8, 13]), (13, [3, 8, 14]), (14, [3, 4, 16]),
            (15, [3, 7, 11]), (16, [3, 7, 13]), (17, [3, 202, 206, 745]),
        ])
        for j in (3, 5, 6, 10, 14):
            changed = rows.copy()
            ci, t, op, body = rows[j]
            changed[j] = ci, wire.binary32(t-.05), op, body
            self.assertFalse(check(changed), j)

    def test_ribbon_requires_a_stopped_miner_and_reciprocal_basics(self):
        # Fold R9, 305.55 s. Ability__Malene__A1, rank two,
        # miner shield 100, Eclipse Prism and Heavy Prism.
        caster = bytearray(hero(281, 1505, 2, 22))
        struct.pack_into(">I", caster, 566, 2)
        struct.pack_into(">III", caster, 350, 2, 462, 512)
        rows = [(30, 300., 0x3f3, bytes(caster)), (30, 300., 0x3f3, hero(436, 1503, 2, 20))]
        rows += [(30, wire.binary32(t), op, bytes.fromhex(body)) for t, op, body in [
            (303.75, 0x03fb, "00000bd3420c8f3b3be7a8f8420cd4fd000000000000"),
            (303.75, 0x03fa, "00000bd3000005df420c8f3b3be7a8f8420cd4fd0000"),
            (305.25, 0x0416, "000005e1420c8f3b3be7a8f8420cd4fd00"),
            (305.5, 0x0428, "000005e1b66b221b417000000100"),
            (305.5, 0x040f, "00000d253e3270a0420c6fa3000000004205da683c90d8013f7ff5c23c90d8013f7ff5c241400000004c1616"),
            (305.55, 0x040d, "00000d262bd51ff700000000004416163b0000000000"),
            (305.55, 0x043e, "00000bd3000005e13c0000002a380061"),
            (305.55, 0x041e, "000005df00000bd3c2a79dd200050300000000000000"),
            (305.55, 0x041e, "00000bd3000005dfc2d2000000050000000000000000"),
            (305.55, 0x041e, "00000bd3000005e1c2834000000a0100000000000000"),
            (305.55, 0x0410, "00000d25420c7a803f000000420840b601"),
        ]]

        def check(records):
            return wire.ribbon_landing(records, 11, 22, {3027: 361, 1503: 436, 1505: 281})

        self.check_mutations(rows, check, [
            (0, [357, 569, 745]), (1, [11, 15]), (2, [3, 7, 16]), (3, [3, 7, 8]),
            (4, [3, 7, 16]), (5, [3, 7, 8, 12]), (6, [3, 7, 20, 36, 41, 43]),
            (7, [13, 14]), (8, [3, 7, 8, 15]), (9, [3, 7, 13, 14]), (10, [3, 7, 13, 14]),
            (11, [3, 8, 13, 14]), (12, [3, 7, 15, 16]),
        ])
        for j in (4, 5, 6, 9, 10, 12):
            changed = rows.copy()
            ci, t, op, body = rows[j]
            changed[j] = ci, wire.binary32(t-.05), op, body
            self.assertFalse(check(changed), j)


class IndependentLandingTests(unittest.TestCase):
    @staticmethod
    def row(tick, opcode, body):
        time = struct.unpack(">f", struct.pack(">f", tick / 20))[0]
        return tick // 200, time, opcode, bytes(body)

    def test_overdrive_wands_need_both_payments_and_unmasked_shield(self):
        # Fold d27eeffe #69929..70133. Native Samuel A rank five,
        # 210 raw, 70% against the tank, 3 s cooldown.
        caster = bytearray(hero(276, 1502, 1, 19))
        struct.pack_into(">I", caster, 566, 5)
        victim = bytearray(hero(403, 1505, 2, 22))
        struct.pack_into(">f", victim, 202, 20.)
        struct.pack_into(">f", victim, 294, 10.)
        tank = bytearray(122)
        struct.pack_into(">III", tank, 0, 289, 0, 4198)
        struct.pack_into(">IB", tank, 112, 0xffffffff, 73)
        rows = [self.row(17420, 0x3f2, tank), self.row(17600, 0x3f3, caster),
                self.row(17600, 0x3f3, victim)]
        rows.extend(self.row(tick, op, bytes.fromhex(body)) for tick, op, body in (
            (17758, 0x416, "000005de4178dd6f3be7a8f8409ff64f01"),
            (17759, 0x428, "000005de81077edd404000000100"),
            (17759, 0x40f, "000013a93e3270a0413bfb030000000040a2b2a23f7fef78bcb7fe663f7fef78bcb7fe6641f0000000621313"),
            (17760, 0x41e, "00001066000005dec3130000000a0100"),
            (17760, 0x410, "000013a94153f9763f00000040a19ea401"),
            (17779, 0x40f, "000013ad3e3270a0413bfb030000000040a2b2a23f7fef78bcb7fe693f7fef78bcb7fe6941f0000000621313"),
            (17780, 0x40d, "000013ae45f6bf5800000000005f131316"),
            (17780, 0x41e, "000005e1000005dec2f5bc87000a0100"),
            (17780, 0x410, "000013ad4153f9763f00000040a19ea401"),
            (17783, 0x41e, "000005e1000005dec33e7bba00050000"),
        ))
        struct.pack_into(">ff", victim, 202, 52.733, 18.181818)
        rows.append(self.row(17800, 0x3f3, victim))

        def accepts(records):
            return wire.fold_overdrive_wands(records, 9, 1502, 1505, -122.86821746826172, rows[12][1])

        self.assertTrue(accepts(rows))
        self.assertFalse(accepts(rows[:-1]))
        self.assertFalse(accepts(rows[:11] + rows[10:]))
        self.assertFalse(accepts(rows[:-1] + [self.row(17795, 0x434, struct.pack(">II", 1505, 1)), rows[-1]]))
        for index, offset in ((0, 3), (0, 115), (1, 569), (2, 202), (3, 16), (4, 8), (5, 41),
                              (6, 8), (7, 3), (8, 42), (9, 16), (10, 9), (11, 4), (11, 16),
                              (12, 13), (13, 202), (13, 294)):
            with self.subTest(index=index, offset=offset):
                self.assertFalse(accepts(self.flipped(rows, index, offset)))

    def test_split_wands_need_two_ends_and_one_victim_per_bolt(self):
        # Fold 50726f74, #541..697 in chunk 46. First victim Ozo,
        # then Ringo. The basic projectile has a third independent ID.
        caster = bytearray(hero(276, 1505, 2, 22))
        struct.pack_into(">I", caster, 566, 4)
        victim = bytearray(hero(243, 1500, 1, 17))
        struct.pack_into(">f", victim, 202, 35.909996)
        first = bytearray(hero(274, 1504, 1, 21))
        struct.pack_into(">f", first, 202, 41.822006)
        rows = [self.row(9200, 0x3f3, b) for b in (caster, victim)]
        rows.extend(self.row(step, op, bytes.fromhex(raw)) for step, op, raw in (
            (9290, 0x416, "000005e1c1b041423be7a8f83ed48df301"),
            (9291, 0x428, "000005e181077edd408000000100"),
            (9291, 0x40f, "0000117b3e3270a0c19dc006000000003ee27723bf7ffb7bbc406ee8bf7ffb7bbc406ee841f0000000621616"),
            (9292, 0x41e, "000005e0000005e1c2d38863000a0100"),
            (9292, 0x410, "0000117bc1a9bfd03f0000003ed971f001"),
            (9310, 0x3fb, "000005dcc1bbb1553be7a8f83f48ba8800"),
            (9311, 0x40f, "0000117f3e3270a0c19dc006000000003ee27723bf7ffb7bbc406ee8bf7ffb7bbc406ee841f0000000621616"),
            (9313, 0x40d, "000011807c33646200000000005f161611"),
            (9313, 0x41e, "000005dc000005e1c2dcbbfb000a0100"),
            (9313, 0x410, "0000117fc1b5bf9a3f0000003ed06cbd01"),
            (9318, 0x41e, "000005dc000005e1c326ca6e00050000"),
        ))

        def accepts(records):
            replay = [self.row(9200, 0x3f3, first), *records]
            return wire.fold_split_wands(replay, 10, 1505, 1500, -110.36714935302734, rows[-1][1])

        self.assertTrue(accepts(rows))
        for index, offset in ((0, 569), (1, 202), (2, 16), (3, 7), (4, 40), (5, 3),
                              (6, 3), (7, 4), (8, 42), (9, 16), (10, 9), (11, 16), (12, 13)):
            with self.subTest(index=index):
                self.assertFalse(accepts(self.flipped(rows, index, offset)))
        self.assertFalse(accepts(rows[:11] + rows[10:]))

    @staticmethod
    def flipped(rows, index, offset):
        changed = list(rows)
        ci, t, op, body = changed[index]
        data = bytearray(body)
        data[offset] ^= 1
        changed[index] = (ci, t, op, bytes(data))
        return changed

    def test_arcane_fire_on_lane_target_requires_the_complete_rank_five_burn(self):
        # Native 389 marks the self-cast slow. The nearby hero also has 387.
        rows = [
            self.row(19487, 0x41d, bytes.fromhex("000005ddc3340000020001000000")),
            self.row(19487, 0x415, bytes.fromhex("000005ddffffffff000000000000")),
            self.row(19487, 0x43e, bytes.fromhex("000005df000005dd3b330000d2740185")),
            self.row(19487, 0x43e, bytes.fromhex("00001d56000005dd3b330000d2760185")),
            self.row(19487, 0x43e, bytes.fromhex("000005df000005dd47000000d27a0183")),
        ]
        hit = bytes.fromhex("00001d56000005ddc2700000000a0100")
        rows.extend(self.row(19487 + n*20, 0x41e, hit) for n in range(1, 8))

        def accepts(records, death=975.5):
            return wire.AdagioFires.lane_burn(records, 10, 1501, 7510, death)

        self.assertTrue(accepts(rows))
        for index, offset in enumerate((5, 8, 15, 9, 9, 3, 7, 12, 14, 8, 13, 15)):
            self.assertFalse(accepts(self.flipped(rows, index, offset)), index)
        self.assertFalse(accepts(rows, 974.))
        self.assertFalse(accepts(rows[:-1]))
        self.assertFalse(accepts(rows + rows[-1:]))
        self.assertFalse(accepts(rows[:-1] + [self.row(19626, 0x41e, hit)]))
        late = self.row(19647, 0x41e, hit)
        self.assertFalse(wire.AdagioFires.lane_burn(rows + [late], len(rows), 1501, 7510, 975.5))

    def test_rank_one_storm_reaches_recall_on_first_contact_tick(self):
        rows = [
            self.row(9800, 0x3f3, hero(285, 1506, 1, 17)),
            self.row(9800, 0x3f3, hero(249, 1503, 2, 20)),
            self.row(9884, 0x43a, struct.pack(">II", 1506, 2)),
            self.row(9884, 0x41d, bytes.fromhex("000005e2c3160000020001000000")),
            self.row(9884, 0x416, struct.pack(">I3fB", 1506, 6., 0., 0., 2)),
            self.row(9884, 0x42e, struct.pack(">Iff", 1506, 0., 0.)),
            self.row(9884, 0x428, bytes.fromhex("000005e25dfac1d5428c00000100")),
        ]
        for n, definition in enumerate((18, 19, 19)):
            rows.append(self.row(9900, 0x40f, struct.pack(
                ">II8fHBB", 6298+n, 0, 0., 0., 0., 1., 0., 1., 0., 0., definition, 17, 17)))
        rows.extend((
            self.row(9911, 0x430, struct.pack(">II", 1506, 1505)),
            self.row(9956, 0x409, struct.pack(">I3fB", 1503, 93., 0., 0., 0)),
            self.row(9992, 0x41e, bytes.fromhex("000005df000005e2c39af699008a0100")),
        ))

        def accepts(records):
            return wire.solar_recall_hit(records, len(records)-1, 1506, 1503, rows[10][1])

        self.assertTrue(accepts(rows))
        for j, offset in enumerate((577, 11, 7, 5, 16, 4, 7, 41, 42, 43, 3, 4, 13)):
            self.assertFalse(accepts(self.flipped(rows, j, offset)), j)
        for tick in (9991, 9993):
            self.assertFalse(accepts(rows[:-1] + [self.row(tick, 0x41e, rows[-1][3])]))
        self.assertFalse(accepts(rows[:8] + rows[9:]))
        self.assertFalse(accepts(rows[:-1] + [self.row(9970, 0x42e, struct.pack(">Iff", 1503, 94., 0.)),
                                              rows[-1]]))

    def test_rank_two_storm_requires_a_predeath_launch_and_six_identical_wound_ticks(self):
        caster = bytearray(hero(285, 1506, 1, 17))
        struct.pack_into(">I", caster, 574, 2)
        struct.pack_into(">II", caster, 350, 1, 522)
        rows = [self.row(21600, 0x3f3, caster),
                self.row(21639, 0x416, struct.pack(">I3fB", 1506, 6., 0., 0., 2))]
        for i in range(5):
            rows.append(self.row(21655, 0x40f, struct.pack(
                ">II8fHBB", 11218+i, 0, 0., 0., 0., 1., 0., 1., 0., 0., 18 if i == 0 else 19, 17, 17)))
        rows.extend((
            self.row(21688, 0x430, struct.pack(">II", 1506, 1501)),
            self.row(21733, 0x43e, bytes.fromhex("000005e3000005e242000000d4ac001d")),
            self.row(21733, 0x41e, bytes.fromhex("000005e3000005e2c3bd95bc008a0100")),
        ))
        rows.extend(self.row(21733 + n * 10, 0x41e, bytes.fromhex("000005e3000005e2c19708ec00050100"))
                    for n in range(1, 7))

        def accepts(records, index=13):
            return wire.solar_spellfire(records, index, 1506, 1507, rows[7][1])

        for index in (13, 14, 15):
            self.assertTrue(accepts(rows, index))
        for index, offset in ((0, 357), (0, 577), (1, 16), (2, 41), (3, 42), (5, 20), (7, 3),
                              (8, 9), (8, 15), (9, 13), (10, 8), (12, 7), (14, 13), (15, 14)):
            with self.subTest(index=index, offset=offset):
                self.assertFalse(accepts(self.flipped(rows, index, offset)))
        self.assertFalse(accepts(rows[:-1]))
        self.assertFalse(accepts(rows + rows[-1:]))
        self.assertFalse(accepts(rows[:-1] + [self.row(21792, 0x41e, rows[-1][-1])]))

    def test_rise_tendril_crossing_requires_the_leap_and_a_separate_basic(self):
        caster = bytearray(hero(281, 1507, 2, 22))
        struct.pack_into(">II", caster, 350, 1, 496)
        struct.pack_into(">f", caster, 158, 195.)
        struct.pack_into(">I", caster, 566, 4)
        victim = bytearray(hero(260, 1506, 1, 17))
        victim[202:210] = bytes.fromhex("4244624e418a2e8c")
        rows = [self.row(15000, 0x3f3, b) for b in (caster, victim)]
        rows += [self.row(tick, op, bytes.fromhex(raw)) for tick, op, raw in (
            (15169, 0x3fb, "000005e2c09a3d2d3d75be293f312e43000000000000"),
            (15174, 0x416, "000005e24042e528000000003fce4a72000000000000"),
            (15176, 0x403, "000005e2417d68764042e5283d75be293fce4a720000"),
            (15178, 0x40d, "000021cb2bd51ff70000000000441616110000000000"),
            (15178, 0x41e, "000005e2000005e3c3409c5e000a0100000000000000"),
            (15184, 0x41e, "000005e2000005e3c32837a400050100000000000000"),
            (15186, 0x42e, "000005e24042e5283fce4a720000"),
        )]
        fan = wire.PiercingEvidence({1507: {"template": 281}}, wire.simulation_tick, 20)
        fan.cast(1507, self.row(15163, 0, b"")[1], 1)
        for pid, (direction, endpoint) in enumerate((
            ("bf7f8e9abd70da3c", "c0a66a423f0000003f901eea"),
            ("bf7caeba3e245191", "c0a35c643f000000403f57c6"),
            ("bf761cc6be8cebd0", "c09c61503f000000bf36b870"),
        ), 8643):
            ident = struct.pack(">I", pid)
            launch = bytes.fromhex("3e3270a040523a83000000003fd018e2" + direction*2 + "41a00000004d1616")
            fan.fire(1507, 758.5, ident+launch)
            fan.detonate(pid, self.row(15179, 0, b"")[1], ident+bytes.fromhex(endpoint+"01"))
        amount = -192.61080932617188
        fan.hit(1507, 1506, rows[6][1], amount)

        def accepts(events):
            return wire.rise_tendril_crossing(events, 5, 1507, 1506, amount, rows[7][1], fan)

        self.assertTrue(accepts(rows))
        for index, offset in ((0, 357), (0, 569), (0, 158), (1, 202), (2, 4), (3, 7), (4, 4),
                              (4, 20), (5, 16), (6, 11), (7, 13), (8, 9)):
            with self.subTest(index=index, offset=offset):
                self.assertFalse(accepts(self.flipped(rows, index, offset)))
        self.assertFalse(accepts(rows[:-1]))
        self.assertFalse(accepts(rows[:7]+rows[6:]))
        self.assertFalse(accepts(rows[:4]+[self.row(15177, 0x403, rows[4][3])]+rows[5:]))
        fan.ends[8643].clear()
        self.assertFalse(accepts(rows))

    def test_kraken_crossing_requires_complete_fan_route_build_and_payments(self):
        actor, target = 1505, 6405
        caster = bytearray(hero(281, actor, 2, 22))
        struct.pack_into(">I", caster, 566, 5)
        struct.pack_into(">II", caster, 350, 1, 496)
        struct.pack_into(">f", caster, 158, 249.54545593)
        rows = [self.row(t, op, bytes.fromhex(raw)) for t, op, raw in (
            (19569, 0x3f8, "5341c1f01a4135f979"),
            (19572, 0x3f8, "5341d804954121d083"),
            (19579, 0x40d, "000018a02bd51ff7000000000044161653"),
            (19579, 0x41e, "00001905000005e1c31e719d000a0100"),
            (19586, 0x41e, "00001905000005e1c3345c3800050100"),
        )]
        rows.append(self.row(19600, 0x3f3, caster))

        def accepts(records, count=3, duplicate=False, flag=1):
            fan = wire.PiercingEvidence({actor: {"template": 281}}, wire.simulation_tick, 20)
            fan.cast(actor, self.row(19565, 0, b"")[1], 1)
            for pid, offset in enumerate((0., -.22, .22)[:count], 6297):
                x, z = 32.35533142, 9.21896362
                angle = math.atan2(.26468515, -.96433491) + offset
                dx, dz = math.cos(angle), math.sin(angle)
                fan.fire(actor, rows[1][1], struct.pack(
                    ">II8fHBB", pid, 0x3e3270a0, x, 0., z, dx, dz, dx, dz, 20., 77, 22, 22))
                fan.detonate(pid, self.row(19581, 0, b"")[1], struct.pack(
                    ">I3fB", pid, x+8.5*dx, .5, z+8.5*dz, flag))
            amount = -158.4438018798828
            for _ in range(1 + duplicate):
                fan.hit(actor, target, rows[2][1], amount, None)
            return wire.kraken_tendril(records, 2, actor, target, amount, rows[4][1], fan)

        self.assertTrue(accepts(rows))
        for index, offset in ((0, 1), (1, 0), (2, 14), (3, 8), (4, 13), (5, 569), (5, 158), (5, 357)):
            with self.subTest(index=index, offset=offset):
                self.assertFalse(accepts(self.flipped(rows, index, offset)))
        self.assertFalse(accepts(rows, count=2))
        self.assertFalse(accepts(rows, duplicate=True))
        self.assertFalse(accepts(rows, flag=0))


def ranged_bonus_replay(flight_ms=None, detonation_id=2315):
    # Skaarf's Spitfire can land in the same frame as a new basic attack.
    # Use the observed times so serialization reproduces the f32 boundary.
    launch = 295.80
    records = [
        (290.0, 0x03F3, hero(255, 1504, 1, 21)),
        (290.0, 0x03F3, hero(259, 1503, 2, 20)),
    ]
    if flight_ms is not None:
        fired = launch - flight_ms / 1000
        records.extend(
            [
                (fired - 0.1, 0x0416, struct.pack(">I3fB", 1504, 26.7, 0, 5.97, 0)),
                (fired, 0x040F, struct.pack(">I36xHBB", 2315, 104, 21, 21)),
            ]
        )
    records.extend(
        [
            (launch, 0x0415, struct.pack(">IIB", 1504, 1503, 10)),
            (launch, 0x040D, struct.pack(">I8xH3B5x", 30260, 104, 21, 21, 20)),
            (launch, 0x041E, struct.pack(">IIfHB7x", 1503, 1504, -400.227, 10, 1)),
        ]
    )
    if flight_ms is not None:
        records.append(
            (launch, 0x0410, struct.pack(">I3fB", detonation_id, 25.56, 0.5, 5.93, 1))
        )
    records.append(
        (launch + 0.2, 0x041E, struct.pack(">IIfHB7x", 1503, 1504, -54.316, 5, 0))
    )
    return b"".join(
        struct.pack(">fIH", seconds, len(body) + 2, opcode) + body
        for seconds, opcode, body in records
    )


def frame(t, op, body):
    return struct.pack(">fIH", t, len(body) + 2, op) + body


class CheckpointMotionTests(unittest.TestCase):
    def test_fold_pad_return_needs_masked_identity_pulses_and_exact_stop(self):
        mode = b"*GameMode_HF_SoloBots*".ljust(64, b"\0")
        settings = struct.pack(">I28x64s4xB", 1500, mode, 1)
        opening = bytearray(hero(446, 1505, 2, 22))
        opening[18:30] = bytes.fromhex("42a670a43fdf9ffa3f3851ec")
        masked = bytearray(opening)
        masked[18:30] = bytes.fromhex("c06369603be7a8f8bfaf3f22")
        masked[713:737] = bytes.fromhex("010101010101010100000f00000000000000000000000000")
        rows = [(0, 0., 0x3f3, opening), (31, 310., 0x3e9, settings),
                (31, 310., 0x3f3, masked), (31, 310., 0x470, b"\0"),
                (31, 313.15, 0x3f8, bytes.fromhex("1642a670a43f3851ec"))]
        for t, handle in [(318., 0x2d81), (318.5, 0x2d84)]:
            for definition, seconds in [(251, 1.5), (253, 5.)]:
                rows.append((31, t, 0x43e, AralWireTests.grant(1505, 1505, definition, seconds, handle)))
                handle += 1
        rows += [(31, 318.95, 0x3fb, bytes.fromhex("000005e142a670a43fdf9ffa3f3851ec000000000000")),
                 (31, 318.95, 0x42e, bytes.fromhex("000005e142a670a43f3851ec"))]

        def check(events):
            return wire.fold_platform_return(events, len(events)-1, 1505)

        self.assertTrue(check(rows))
        self.assertTrue(check(rows[:4]+rows[5:]))
        self.assertFalse(check(rows[:5]+rows[7:]))
        for j, offset in [(0, 19), (1, 100), (2, 723), (4, 3), (5, 15), (6, 8),
                          (7, 7), (8, 15), (9, 11), (9, 21), (10, 5)]:
            with self.subTest(row=j, offset=offset):
                changed = bytearray(rows[j][3])
                changed[offset] ^= 1
                self.assertFalse(check(rows[:j]+[(*rows[j][:3], changed)]+rows[j+1:]))

    def test_fold_masked_dash_endpoint_requires_the_exact_launch_fix(self):
        # 8033dd36 #4266..69 repeats the origin immediately after 0403.
        # c65272bb chunk 1 #67 supplies the masked checkpoint layout.
        mode = b"*GameMode_HF_SoloBots*".ljust(64, b"\0")
        settings = struct.pack(">I28x64s4xB", 1500, mode, 1)
        original = hero(249, 1504, 2, 20)
        origin = bytes.fromhex("000005e04045ac7340242ae00000")
        slide = bytes.fromhex("000005e041a0072a40963be43d192e1f3fafcabf0000")
        restored = bytearray(original)
        restored[713:737] = bytes.fromhex("010101010101010100000f00000000000000000000000000")
        restored[18:30] = slide[8:20]
        for change in ("", "prior", "actor", "late", "mode", "padding", "speed", "flight", "later"):
            with self.subTest(change=change):
                dash = bytearray(slide)
                if change == "mode":
                    dash[20] = 1
                if change == "padding":
                    dash[21] = 1
                if change in ("speed", "flight"):
                    struct.pack_into(">f", dash, 4, 0. if change == "speed" else .1)
                other = bytes.fromhex("000005e04045ac7340242ae10000")
                rows = [(0, 0., 0x03e9, settings), (0, 0., 0x046f, mode + bytes(5)),
                        (0, 0., 0x03f3, original), (0, 0., 0x0470, bytes(1)),
                        (0, 2., 0x042e, other if change == "prior" else origin),
                        (0, 2., 0x0403, bytes(dash)),
                        (0, 2.1 if change == "late" else 2., 0x042e, origin)]
                if change == "actor":
                    rows[5] = 0, 2., 0x0403, struct.pack(">I", 1503) + slide[4:]
                if change == "later":
                    rows.append((0, 3., 0x042e, other))
                rows.extend([(1, 10., 0x03e9, settings), (1, 10., 0x046f, mode + bytes(5)),
                             (1, 10., 0x03f3, bytes(restored))])
                self.assertEqual(wire.fold_restored_positions(rows), set() if change else {len(rows)-1})

    def test_fold_seek_keeps_the_live_walk_budget_and_still_rejects_snaps(self):
        mode = b"*GameMode_HF_SoloBots*".ljust(64, b"\0")
        settings = struct.pack(">I28x64s4xB", 1500, mode, 1)
        enemy = bytearray(hero(249, 1503, 2, 20))
        struct.pack_into(">f", enemy, HERO_MOVE_SPEED_OFFSET, 4.)
        opening = [(0, 0., 0x03E9, settings), (0, 0., 0x046F, mode + bytes(5)),
                   (0, 0., 0x03F3, hero(242, 1500, 1, 16)), (0, 0., 0x03F3, bytes(enemy)),
                   (0, 0., 0x0470, bytes(1)), (0, 2., 0x042E, struct.pack(">Iff", 1503, 0., 0.))]
        for visible, distance, expected in [(False, 20., True), (False, 60., False), (True, 20., False)]:
            with self.subTest(visible=visible, distance=distance):
                enemy[713:721] = bytes([1]) * 8
                enemy[722], enemy[723] = int(visible), 15
                seek = [(1, 10., 0x03E9, settings), (1, 10., 0x046F, mode + bytes(5)),
                        (1, 10., 0x03F3, bytes(enemy)), (1, 10., 0x0470, bytes(1)),
                        (1, 10.5, 0x042E, struct.pack(">Iff", 1503, distance, 0.))]
                with patch.object(wire, "resolve_vgr_files", return_value=("manifest:standard_bots_solo", [])), \
                        patch.object(wire, "read_all_records", return_value=opening + seek):
                    result = verify_replay(Path("fold"))
                self.assertEqual(result["checks"]["corr_042e_no_gt5u_snaps"]["pass"], expected)

    def test_fold_fog_repeats_only_the_registered_live_position(self):
        # c65272bb chunk 1 #67, actor 1519. The team mask is independent
        # of the position. Fold uses the same 24 bytes for a masked slot.
        mode = b"*GameMode_HF_SoloBots*".ljust(64, b"\0")
        settings = struct.pack(">I28x64s4xB", 1500, mode, 1)
        for change in ("", "slot", "actor", "team", "template", "mask", "aux", "required",
                       "position", "later fix", "removed", "viewer", "scene", "live"):
            with self.subTest(change=change):
                original = hero(249, 1503, 2, 20)
                restored = bytearray(original)
                restored[713:737] = bytes.fromhex("010101010101010100000f00000000000000000000000000")
                struct.pack_into(">fff", restored, 18, -4., .007, 5.)
                for name, offset in (("slot", 745), ("actor", 11), ("team", 15), ("template", 3),
                                     ("mask", 722), ("aux", 730), ("required", 714), ("position", 29)):
                    if change == name:
                        restored[offset] ^= 1
                rows = [(0, 0., 0x03E9, settings), (0, 0., 0x046F, mode + bytes(5)),
                        (0, 0., 0x03F3, original), (0, 0., 0x0470, bytes(1)),
                        (0, 1., 0x042E, struct.pack(">Iff", 1503, -4., 5.))]
                if change == "later fix":
                    rows.append((0, 2., 0x042E, struct.pack(">Iff", 1503, -3., 5.)))
                if change == "removed":
                    rows.append((0, 2., 0x040B, struct.pack(">I", 1503)))
                rows.extend([(1, 10., 0x03E9, bytes(101) if change == "viewer" else settings),
                             (1, 10., 0x046F, bytes(69) if change == "scene" else mode + bytes(5))])
                if change == "live":
                    rows.append((1, 10., 0x0470, bytes(1)))
                rows.append((1, 10., 0x03F3, bytes(restored)))
                self.assertEqual(wire.fold_restored_positions(rows), set() if change else {len(rows)-1})

    def test_aral_walk_sample_needs_the_published_route_and_both_sight_rows(self):
        # b98d3255 +1009. At 180 s Lance resumes the 178.85 s order.
        # c65272bb chunk 2 #57 repeats the same slot and planar words
        # as chunk 1 #1353. A changed goal is a new order.
        for change in ("", "slot", "goal", "order", "time", "viewer", "ally", "hidden",
                       "dead", "mask", "chunk", "dismissed", "padding"):
            with self.subTest(change=change):
                body = bytearray(hero(275, 1501, 2, 17))
                body[714], body[723] = 1, 15
                body[333] = int(change == "dead")
                body[722] = int(change == "mask")
                order = bytes.fromhex("114207ec20bf9d0125")
                goal = struct.unpack_from(">ff", order, 1)
                if change == "slot":
                    order = bytes([18]) + order[1:]
                if change == "goal":
                    order = order[:-1] + bytes([order[-1] ^ 1])
                if change == "padding":
                    order += bytes(4) + b"\1"
                rows = [(1, 180., 0x03F3, bytes(body)), (1, 180., 0x03F8, order),
                        (1, 180., 0x042B, struct.pack(">I4B", 1501, 1 + (change == "viewer"), 1,
                                                      0 if change == "hidden" else 5, 0)),
                        (1 + (change == "chunk"), 180., 0x042B,
                         struct.pack(">I4B", 1501 + (change == "ally"), 2, 1, 15, 0))]
                if change == "dismissed":
                    rows.insert(1, (1, 180., 0x0470, bytes(1)))
                ev = wire.AralEvidence([AralWireTests.scene], {})
                ev.viewer_team, ev.checkpoint = 1, (1, 180.)
                moves = [(180. if change == "time" else 178.85, 0x03F9 if change == "order" else 0x03F8, *goal)]
                self.assertEqual(ev.restored_walk(rows, 0, moves), not change)


class AralWireTests(unittest.TestCase):
    scene = (0, 0., 0x046F, b"*GameMode_Aral_Casual*".ljust(69, b"\0"))

    @staticmethod
    def grant(target, source, definition, duration, instance=42):
        return struct.pack(">IIeIH", target, source, duration, instance, definition)

    @staticmethod
    def spawn(template, owner):
        return struct.pack(">I4xI100xIB", template, 4000, owner, 35)

    @staticmethod
    def hit(target, source, amount, word=10, kind=1):
        return struct.pack(">IIfHBB", target, source, amount, word, kind, 0)

    def audit(self, template, rows):
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "aral.vgr"
            path.write_bytes(frame(*self.scene[1:]) + frame(0, 0x03F3, hero(template, 1500, 1, 16))
                             + frame(0, 0x03F3, hero(245, 1501, 2, 17))
                             + b"".join(frame(*row) for row in rows))
            return verify_replay(path)

    def evidence(self, template, rows):
        from verify_wire_contract import AralEvidence
        records = [self.scene] + [(0, *row) for row in rows]
        evidence = AralEvidence(records, {1500: template, 1501: 245, 2001: 287})
        for i in range(len(records)):
            evidence.observe(records, i)
        return evidence, records

    def sigil_rows(self, change, *, rise):
        lyra = bytearray(hero(269, 1500, 1, 16))
        struct.pack_into(">I", lyra, 566, 2)
        owner = 1501 if change == "owner" else 1500
        slot = 17 if change == "slot" else 16
        cast = struct.pack(">IfffB", 1500, float(change == "aim"), 0., 0., int(change == "cast"))
        shot = struct.pack(">IIffffHBB", 2211, 0x3e3270a0, 0., 0., 0., 0., 67, slot, slot)
        rows = [(0, 0., 0x3f3, lyra), (0, 0., 0x3f3, hero(245, 1501, 2, 17)),
                (0, self.at_tick(12 if rise else 9), 0x416, cast), (0, self.at_tick(14), 0x40e, shot),
                (0, 1., 0x3f2, self.spawn(271, owner)),
                (0, 1., 0x43e, self.grant(4000, 1500, 61, -1., 41)),
                (0, 1., 0x43e, self.grant(4000, 1500, 712, -1., 42)),
                (0, 1., 0x43e, self.grant(1500, 1500, 716, -1., 43))]
        cd = struct.pack(">IIfB", 1500, 0x589c2e36, 7., 1)
        close = struct.pack(">II", 4000, 42 + (change == "handle"))
        # Rise f277ef7f. Thirteen contacts, then 53 idle samples and
        # four more contacts. The last four land 4.4..4.7 s after death.
        final_sample = 70 if rise else 31
        for n in range(1, final_sample+1):
            t = self.at_tick(20+2*n)
            if n == 23 and rise:
                rows.extend([(0, t, 0x430, struct.pack(">II", 1500, 1501)),
                             (0, t, 0x428, cd if change != "cooldown" else cd[:-1]+b"\0")])
            if n == 5 and change == "early":
                rows.append((0, t, 0x445, close))
            if n == 8 and change == "destroy":
                rows.append((0, t, 0x40b, struct.pack(">I", 4000)))
            active = not rise or n <= 13 or n >= 67
            if rise and active:
                target = 1500 if change == "victim" and n <= 13 else 1501
                rows.append((0, t, 0x41e, self.hit(target, 1500, -11.)))
            if n == final_sample:
                if rise:
                    rows.extend([(0, t, 0x41e, self.hit(1501, 1500, -129. if change == "burst" else -130.)),
                                 (0, t, 0x41e, self.hit(3000, 1500, -65.)),
                                 (0, t, 0x445, close)])
                else:
                    # lyra_pulses.tsv #77815..22, positive f32 residue after 30 payments.
                    marker = self.grant(1500, 1500, 715, .2, 44)
                    marker += struct.pack(">HIIII", 1, 0, 0, 4000 + (change == "marker"), 0)
                    tiny = bytes.fromhex("000005dc000005dc37f5851f00050000")
                    rows.extend([(0, t, 0x41e, self.hit(1500, 1500, 13.75, 5, 0)),
                                 (0, t, 0x43f, marker), (0, t, 0x445, close),
                                 (0, t, 0x445, struct.pack(">II", 1500, 43)), (0, t, 0x428, cd),
                                 (0, t, 0x41e, self.hit(1500, 1500, .01, 5, 0) if change == "amount" else tiny),
                                 (0, t, 0x43e, self.grant(1500, 1500, 713, 2., 45))])
            if n != 9 or change != "missing":
                rows.append((0, t, 0x41d, struct.pack(">If4B", 4000, -100/3 if active else -25/3, 0, 0, 1, 0)))
        rows.append((0, t, 0x40b, struct.pack(">I", 4000)))
        return rows

    def test_fold_goop_landing_on_death_needs_paid_aim_and_owned_ignition(self):
        # 2becf48d #5659..61 and #5805..07. Fold grants are compact.
        for change in ("", "aim", "cooldown", "death", "owner", "oil", "sight", "ignition", "life", "reuse"):
            rows = [(0, self.at_tick(193), 0x416, struct.pack(">IfffB", 1500, float(change == "aim"), 0., 0., 1)),
                    (0, 9.75, 0x428, struct.pack(">IIfB", 1500, 0x50996529, 6.65 + (change == "cooldown"), 1)),
                    (0, 10., 0x430, struct.pack(">II", 1500 + (change == "death"), 1501)),
                    (0, 10., 0x3f2, self.spawn(375, 1500 + (change == "owner"))),
                    (0, 10., 0x43e, self.grant(4000, 1500, 491, -1., 41)),
                    (0, 10., 0x43e, self.grant(4000, 4000, 61, 2.2, 42)),
                    (0, 10., 0x43e, self.grant(4000, 1500, 492, -1., 43)),
                    (0, 10., 0x43e, self.grant(4000, 1500, 39, 5. + (change == "life"), 44 - (change == "reuse")))]
            if change in ("oil", "sight", "ignition"):
                rows.pop({"oil": 4, "sight": 5, "ignition": 6}[change])
            burns = wire.SkaarfBurns({1500: {"template": 255}})
            burns.fold_release(rows, len(rows)-1, 10.)
            self.assertEqual(burns.has_ignited_pool(1500, 14.8), not change, change)
            self.assertFalse(burns.has_ignited_pool(1500, 15.5))

    def test_fold_gust_interleaved_lane_attack_needs_both_reveals_and_hero_slots(self):
        for change in ("", "fix", "lane", "owned", "victim", "other", "grant", "slot", "projectile", "cooldown"):
            rows = [(0, 0., 0x3f3, hero(926, 1500, 1, 18)), (0, 0., 0x3f3, hero(245, 1501, 2, 19)),
                    (0, 1., 0x3fa, struct.pack(">IIfff", 1500, 1501, 3., 0., 5.)),
                    (0, 1., 0x42e, struct.pack(">Iff", 1500, 3., 5. + (change == "fix"))),
                    (0, 1., 0x415, struct.pack(">IIB", 4000, 4001, int(change == "lane"))),
                    (0, 1., 0x415, struct.pack(">IIB", 1500, 1501 + (change == "victim"), 9)),
                    (0, 1., 0x43e, self.grant(1500, 1500, 61, 2.2, 41)),
                    (0, 1., 0x43e, self.grant(4000, 4000 + (change == "other"), 61, 2.2, 42 - (change == "grant"))),
                    (0, 1., 0x40d, struct.pack(">IIIH3B", 47, 1, 0, 0 if change == "projectile" else 222,
                                              18, 18, 19 + (change == "slot"))),
                    (0, 1.25, 0x416, struct.pack(">IfffB", 1500, 4., 0., 6., 0)),
                    (0, 1.25, 0x428, struct.pack(">IIfB", 1500, 0x6caed088, 7.2 + (change == "cooldown"), 1))]
            self.assertEqual(wire.fold_gust_cast(rows, 9, 1500, (3., 5.),
                                                 minion=lambda a: a in (4000, 4001) and change != "owned"),
                             None if change else ((3., 5.), 2.5), change)

    def test_rise_mad_cannon_requires_distinct_shell_and_both_basic_payments(self):
        # SAW C +4512, +4800, +4872. Recorded 0x041E f32, independent of verifier formula.
        for change in ("", "rank", "cost", "weapon", "shell", "target", "gain", "damage", "end", "late",
                       "duplicate", "followup", "school"):
            caster, victim = bytearray(hero(250, 1500, 1, 17)), bytearray(hero(245, 1501, 2, 22))
            struct.pack_into(">I", caster, 574, 2 + (change == "rank"))
            struct.pack_into(">fff", caster, 214, 100., 200. + (change == "weapon"), 0.)
            struct.pack_into(">fff", victim, 202, 52.733009338378906, 70., 0.)
            damage = -260.4014587402344 + (change == "damage")

            def shot(pid, profile, slot=22):
                return struct.pack(">IIIH3B", pid, 0x97210b3e, 0, profile, 17, 17, slot)

            rows = [(0, self.at_tick(tick), op, body) for tick, op, body in [
                (0, 0x3f3, caster), (0, 0x3f3, victim),
                (12, 0x41d, struct.pack(">If4B", 1500, -40. + (change == "cost"), 2, 0, 1, 0)),
                (12, 0x415, struct.pack(">IIB", 1500, 0xffffffff, 3)),
                (12, 0x41c, struct.pack(">IIf3B", 1500, 1500, 40., 4, 1, 0)),
                (12, 0x428, struct.pack(">IIfB", 1500, 0xc3bc8107, 20., 1)),
                (14, 0x40d, shot(70, 101)), (18, 0x40d, shot(71, 103 + (change == "shell"), 22 + (change == "target"))),
                (18, 0x41e, self.hit(1501, 1500, -157.95, 5, 0)),
                (18, 0x41c, struct.pack(">IIf3B", 1500, 0xffffffff, 5. + (change == "gain"), 4, 1, 0)),
                (20, 0x40d, shot(72, 101)), (20, 0x41e, self.hit(1501, 1500, damage, 10, 1 + (change == "school"))),
                (20 + (change == "late"), 0x410, struct.pack(">IfffB", 71 + (change == "end"), -40., .5, -2., 1)),
                (24, 0x41e, self.hit(1501, 1500, -166.85, 5, int(change == "followup"))),
                (24, 0x41e, self.hit(1501, 1500, -745.18))]]
            if change == "duplicate":
                rows.insert(12, rows[11])
            self.assertEqual(wire.rise_mad_cannon(rows, 10, 1500, 1501, damage, self.at_tick(24)), not change, change)

    def test_posthumous_first_sigil_contact_requires_the_complete_amplified_burst(self):
        rows = self.sigil_rows("", rise=True)[:8]
        caster = bytearray(rows[0][3])
        struct.pack_into(">I", caster, 566, 5)
        victim = bytearray(rows[1][3])
        struct.pack_into(">ff", victim, 202, 60.006988525390625, 115.)
        struct.pack_into(">f", victim, 346, 338.63665771484375)
        rows[:2] = [(0, 0., 0x3f3, caster), (0, 0., 0x3f3, victim),
                    (0, .5, 0x430, struct.pack(">II", 4300, 1502)),
                    (0, .5, 0x43e, self.grant(4300, 4300, 61, 2.2))]
        rows[4:4] = [(0, .5, 0x41d, struct.pack(">If4B", a, 160., 6, 0, 1, 0))
                     for a in range(1500, 1510, 2)]
        # f277ef7f, 1529.60 to 1540.60. 106 idle debits followed
        # by four active samples, all after the caster's death.
        hits = set()
        for n in range(1, 111):
            t = self.at_tick(20+2*n)
            if n == 59:
                rows += [(0, t, 0x430, struct.pack(">II", 1500, 1501)),
                         (0, t, 0x428, struct.pack(">IIfB", 1500, 0x589c2e36, 8.5, 1))]
            if n > 106:
                hits.add(len(rows))
                rows.append((0, t, 0x41e, self.hit(1501, 1500, -13.18147087097168)))
            if n == 110:
                for actor, amount in [(1501, -149.99618530273438), (3000, -206.25), (3001, -103.125)]:
                    hits.add(len(rows))
                    rows.append((0, t, 0x41e, self.hit(actor, 1500, amount)))
                rows.append((0, t, 0x445, struct.pack(">II", 4000, 42)))
            debit = -1000 * (4 if n > 106 else 1) / 120
            rows.append((0, t, 0x41d, struct.pack(">If4B", 4000, debit, 0, 0, 1, 0)))
        rows.append((0, t, 0x40b, struct.pack(">I", 4000)))

        def accepted(events):
            return wire.sigil_payments(events, {1500: 269, 4300: 331, 3001: 333},
                                       lambda actor: actor == 3000, {0})[0]

        self.assertEqual(accepted(rows), hits)
        first = min(hits)
        self.assertFalse(accepted(rows[:first]+rows[first:first+1]+rows[first:]))
        self.assertFalse(accepted(rows[:2]+[(*rows[2][:3], rows[2][3][:4])]+rows[3:]))
        for j, offset in [(0, 569), (1, 202), (1, 346), (2, 3), (3, 15), (5, 4),
                          (19, 5), (-3, 7), (-1, 3), *((j, 11) for j in hits)]:
            with self.subTest(row=j, offset=offset):
                changed = bytearray(rows[j][3])
                changed[offset] ^= 1
                j %= len(rows)
                self.assertFalse(accepted(rows[:j]+[(*rows[j][:3], bytes(changed))]+rows[j+1:]))

    def test_full_idle_sigil_requires_first_slot_upgrade_and_all_120_debits(self):
        for change in ("", "level", "slot", "stale", "rank", "missing", "damage", "aura", "destroy", "death", "cp"):
            rows = self.sigil_rows("", rise=True)[:8]
            struct.pack_into(">I", rows[0][3], 566, 4)
            rows[2:2] = [(0, .25, 0x434, struct.pack(">II", 1500, 1 + (change == "level"))),
                         (0, .5, 0x43a, struct.pack(">II", 1500, int(change == "slot")))]
            confirmed = bytearray(rows[0][3])
            struct.pack_into(">I", confirmed, 566, 5 - (change == "rank"))
            struct.pack_into(">f", confirmed, 158, float(change == "cp"))
            for n in range(1, 121):
                t = self.at_tick(20 + 2*n)
                if n == 5 or n == 95:
                    checkpoint = rows[0][3] if n == 5 and change == "stale" else confirmed
                    rows.append((1 if n == 5 else 2, t, 0x3f3, checkpoint))
                if n == 50 and change != "death":
                    rows.extend([(1, t, 0x430, struct.pack(">II", 1500, 1501)),
                                 (1, t, 0x428, struct.pack(">IIfB", 1500, 0x589c2e36, 7., 1))])
                if n == 120:
                    rows.extend([(2, t, 0x41e, self.hit(3000, 1500, -165. + (change == "damage"))),
                                 (2, t, 0x445, struct.pack(">II", 4000, 42 + (change == "aura")))])
                if n != 40 or change != "missing":
                    rows.append((int(n >= 5) + int(n >= 95), t, 0x41d, struct.pack(">If4B", 4000, -25/3, 0, 0, 1, 0)))
            rows.append((2, t, 0x40b, struct.pack(">I", 4000 + (change == "destroy"))))
            hits, _ = wire.sigil_payments(rows, {1500: 269}, lambda a: a == 3000, {0, 1, 2})
            self.assertEqual(hits, set() if change else {len(rows)-4}, change)

    def test_idle_sigil_detonation_requires_exact_overdrive_build_and_terminal_meter(self):
        # ff8a37e1 #56388..89, DetonateDamageHeroes 80 + 4*50 + 50.
        for change in ("", "rank", "cp", "missing", "early", "duplicate", "value", "close", "owned", "death"):
            rows = self.sigil_rows("", rise=True)[:8]
            caster = rows[0][3]
            struct.pack_into(">I", caster, 566, 4 if change == "rank" else 5)
            struct.pack_into(">f", caster, 158, float(change == "cp"))
            for n in range(1, 99 if change == "early" else 100):
                t = self.at_tick(20 + 2*n)
                if n <= 7:
                    rows.append((0, t, 0x41e, self.hit(1501, 1500, -11.)))
                if n == 50 and change != "death":
                    rows.extend([(0, t, 0x430, struct.pack(">II", 1500, 1501)),
                                 (0, t, 0x428, struct.pack(">IIfB", 1500, 0x589c2e36, 7., 1))])
                if n == 70:
                    rows.append((1, t, 0x3f3, caster))
                if n == 99:
                    rows.extend([(1, t, 0x41e, self.hit(3000, 1500, -165.)),
                                 (1, t, 0x41e, self.hit(3000 if change == "duplicate" else 3001,
                                                        1500, -164. if change == "value" else -165.)),
                                 (1, t, 0x445, struct.pack(">II", 4000, 42 + (change == "close")))])
                if n != 40 or change != "missing":
                    rows.append((int(n >= 70), t, 0x41d,
                                 struct.pack(">If4B", 4000, -100/3 if n <= 7 else -25/3, 0, 0, 1, 0)))
            rows.append((1, t, 0x40b, struct.pack(">I", 4000)))
            hits, _ = wire.sigil_payments(rows, {1500: 269}, lambda a: a >= 3000 and change != "owned", {0, 1})
            self.assertEqual(len(hits), 0 if change else 2, change)

    def test_sigil_damage_requires_living_placement_prior_pulse_and_unbroken_meter(self):
        from verify_wire_contract import sigil_payments
        for change in ("", "owner", "slot", "cast", "aim", "early", "destroy", "victim",
                       "missing", "handle", "burst", "owned", "cooldown"):
            rows = self.sigil_rows(change, rise=True)
            hits, heals = sigil_payments(rows, {1500: 269}, lambda a: a == 3000 and change != "owned", {0})
            expected = [i for i, (_, t, op, _) in enumerate(rows)
                        if op == 0x41e and t > 7. and (not change or t < 8. and change in ("handle", "burst", "owned"))]
            self.assertEqual(sorted(hits), expected, change)
            self.assertFalse(heals)

    def test_sigil_residue_requires_exact_child_formatter_and_both_closures(self):
        from verify_wire_contract import sigil_payments
        for change in ("", "owner", "slot", "cast", "aim", "early", "destroy", "marker",
                       "missing", "handle", "amount"):
            rows = self.sigil_rows(change, rise=False)
            hits, heals = sigil_payments(rows, {1500: 269}, lambda _: False, set())
            self.assertFalse(hits)
            self.assertEqual(heals, set() if change else {len(rows)-4}, change)

    def test_idle_terminal_sigil_needs_two_measured_pulses_and_unchanged_healing_stats(self):
        from verify_wire_contract import sigil_payments

        # ff8a37e1 #77815..22. The earlier child's formatter measures
        # 13.75 HP per sample. The second field has only enemy contacts.
        for change in ("", "mode", "marker", "single", "rank", "health", "gap", "cost", "amount", "handle"):
            first = self.sigil_rows(change if change == "marker" else "", rise=False)
            marker = next(i for i, row in enumerate(first) if row[2] == 0x43f)
            pulse = first[marker-1:marker+1]
            for n in range(29 if change == "single" else 28, 30):
                t = self.at_tick(20+2*n)
                at = next(i for i, row in enumerate(first) if row[1] == t)
                first[at:at] = [(ci, t, op, b) for ci, _, op, b in pulse]
            if change == "rank":
                first.append((0, 4.5, 0x43a, struct.pack(">II", 1500, 0)))
            if change == "health":
                first.append((0, 4.5, 0x41c, struct.pack(">IIf4B", 1500, 1, 50., 0, 1, 0, 0)))
            second = self.sigil_rows(change if change in ("amount", "handle") else "", rise=False)
            for ci, t, op, body in second[2:]:
                if op == 0x43f or (op == 0x41e and struct.unpack_from(">f", body, 8)[0] > 1):
                    continue
                if op == 0x41d:
                    if t == self.at_tick(32) and change == "gap":
                        continue
                    if t == self.at_tick(82):
                        if change != "cost":
                            body = struct.pack(">If4B", 4000, -25/3, 0, 0, 1, 0)
                    else:
                        first.append((ci, self.at_tick(round(t*20)+100), 0x41e, self.hit(1501, 1500, -10.)))
                if op == 0x3f2:
                    body = body[:8] + struct.pack(">I", 4001) + body[12:]
                elif body[:4] == struct.pack(">I", 4000):
                    body = struct.pack(">I", 4001) + body[4:]
                first.append((ci, self.at_tick(round(t*20)+100), op, body))
            _, heals = sigil_payments(first, {1500: 269}, lambda _: False, set(), aral=change != "mode")
            self.assertEqual(len(first)-4 in heals, not change, change)

    def test_bloodsong_requires_two_stat_layers_and_exact_adjacent_payment(self):
        from verify_wire_contract import AralEvidence
        # b98d3255 #12606..10, damage followed by the actual rounded HP change.
        for change in ("", "grant", "stat", "debit", "credit", "flags", "time", "spent", "hero"):
            rows = [self.scene] + [(0, 107.05, op, bytes.fromhex(raw)) for op, raw in (
                (0x43e, "000005e0000005e0bc00000032ce019b"),
                (0x41c, "000005e0ffffffff3c449ba617010000"),
                (0x41c, "000005e0ffffffff3c449ba618010000"),
                (0x41e, "000005dd000005e0c12a752400030100"),
                (0x41e, "000005e0ffffffff3e02f00000050000"))]
            if change in ("grant", "stat"):
                del rows[1 if change == "grant" else 3]
            if change in ("debit", "credit", "flags"):
                j = -1 if change == "credit" else -2
                data = bytearray(rows[j][3])
                data[{"debit": 9, "credit": 11, "flags": 15}[change]] ^= 1
                rows[j] = (*rows[j][:3], bytes(data))
            if change == "time":
                rows[-1] = (0, 107.1, *rows[-1][2:])
            if change == "spent":
                rows.insert(-2, (0, 107.05, 0x443, struct.pack(">III", 1504, 0x32ce, 0)))
            e = AralEvidence(rows, {1504: 245 if change == "hero" else 249})
            for i in range(len(rows)):
                e.observe(rows, i)
            self.assertEqual(e.paired_heal(rows, i), not change, change)

    def test_crystal_book_share_requires_unspent_inventory(self):
        for change in ("", "consumed", "missing", "school"):
            rows = [(1., 0x43d, struct.pack(">III", 1500, 499, 22))]
            if change == "consumed":
                rows.append((1., 0x44b, struct.pack(">II", 1500, 22)))
            if change == "missing":
                rows.clear()
            rows.extend([(2., 0x41e, self.hit(1501, 1500, -10., 10, int(change != "school"))),
                         (2., 0x41e, self.hit(1500, 0xffffffff, .5, 5, 0))])
            e, records = self.evidence(432, rows)
            self.assertEqual(e.paired_heal(records, len(records)-1), not change, change)

    def test_fog_distance_only_credits_confirmed_action_time_at_sight_gain(self):
        from verify_wire_contract import AralEvidence
        for change in ("", "item", "consumed", "source", "team", "duration", "visible", "sight", "rally"):
            rows = [self.scene, (0, 1., 0x43d, struct.pack(">III", 1500, 496 if change == "item" else 497, 77))]
            if change == "consumed":
                rows.append((0, 1., 0x44b, struct.pack(">II", 1500, 77)))
            if change != "visible":
                rows.append((0, 2., 0x42b, struct.pack(">I4B", 1500, 1, 1, 0, 0)))
            if change == "rally":
                rows.append((0, 3., 0x43e, self.grant(1500, 1500, 1164, 9.)))
            else:
                for handle in (40, 41):
                    sprint = self.grant(1501, 1501 if change == "source" else 1500, 282,
                                        2. if change == "duration" else 3., handle)
                    rows.append((0, 3., 0x43e, sprint))
            rows.extend([(0, 7., 0x42e, struct.pack(">Iff", 1500, 1., 1.)),
                         (0, 7., 0x42b, struct.pack(">I4B", 1500, 1, 1, int(change != "sight"), 0))])
            e = AralEvidence(rows, {1500: 440 if change == "rally" else 245, 1501: 249})
            e.viewer_team = 1
            e.sides.update({1500: 2, 1501: 1 if change == "team" else 2})
            for i in range(len(rows)-2):
                e.observe(rows, i)
            self.assertAlmostEqual(e.hidden_distance(rows, len(rows)-2, 4.),
                                   2.5 * 3 * 6.5/9 if change == "rally" else 0. if change else 6., msg=change)

    def test_capped_turret_refresh_needs_two_witnessed_layers(self):
        from verify_wire_contract import TurretRamp, aral_turret_amp
        for change in ("", "source", "stat", "school", "expired", "reused", "one_layer"):
            ramp = TurretRamp()
            for n, t in enumerate((1., 3., 8. if change == "expired" else 6.)):
                instance = 51 if change == "reused" and n == 2 else 50+n
                rows = [(0, t, 0x41e, self.hit(1500, 2007, -210., 0, 2 if change == "school" else 3)),
                        (0, t, 0x43e, self.grant(2007, 2006 if change == "source" else 2007, 193, 4., instance))]
                delta = .5 if change == "stat" or change == "one_layer" and n == 1 else .625
                for stat in (13, 14):
                    rows.append((0, t, 0x41c, struct.pack(">IIfBBH", 2007, 0xffffffff, delta if n < 2 else 0., stat, 1, 0)))
                if aral_turret_amp(rows, 1, {1500}, ramp if ramp.instance else None):
                    ramp.apply(t, instance, 4.)
            self.assertEqual(ramp.expiries == [10.], not change, change)

    def test_chase_brake_requires_face_swing_reveals_and_skye_lock(self):
        from verify_wire_contract import AralEvidence
        for skye in (False, True):
            for change in ("", "point", "victim", "selector", "reveal", "mode", "tick", "lock"):
                stop = (0, 2., 0x3fb, struct.pack(">IfffB", 1500, 0., 0., 0., 0))
                face = (0, 2., 0x3fa, struct.pack(">IIfff", 1500, 1501, float(change == "point"), 0., 0.))
                rows = [stop, face] if skye else [face, stop]
                play = struct.pack(">IIB", 1500, 1502 if change == "victim" else 1501,
                                   1 if change == "selector" else 13 if skye else 7)
                rows.extend([(0, 2.1 if change == "tick" else 2., 0x415, play),
                             (0, 2., 0x43e, self.grant(1500, 1500, 61, 2.2)),
                             (0, 2., 0x43e, self.grant(1500, 1500, 65 if change == "reveal" else 66, 2.2, 43))])
                if skye and change != "lock":
                    rows.append((0, 2., 0x43e, self.grant(1500, 1500, 605, 1.69921875, 44)))
                e = AralEvidence(rows, {1500: 265 if skye else 259, 1501: 245})
                self.assertEqual(e.attack_stop(rows, 0 if skye else 1, blitz=skye and change != "mode",
                                               rise=not skye and change != "mode"),
                                 not change or change == "lock" and not skye, (skye, change))

    def test_lorelai_pool_payment_requires_arming_and_exact_expiry(self):
        from verify_wire_contract import FieldContacts
        for change in ("", "cast", "owner", "arm", "destroy", "expiry", "payment", "type"):
            cast = struct.pack(">IfffB", 1500, float(change == "cast"), 0., 0., 0)
            rows = [(0, 1., 0x416, cast), (0, 1., 0x3f2, self.spawn(410, 1501 if change == "owner" else 1500)),
                    (0, 1., 0x43e, self.grant(4000, 4000, 61, 2.2)),
                    (0, 1., 0x43e, self.grant(4000, 1500, 949, .8, 43)),
                    (0, self.at_tick(37 if change == "arm" else 36), 0x43e, self.grant(4000, 1500, 950, 8., 44))]
            if change == "destroy":
                rows.append((0, 7., 0x40b, struct.pack(">I", 4000)))
            t = self.at_tick(195 if change == "expiry" else 196)
            rows.extend([(0, t, 0x43e, self.grant(4000, 1500, 38, .2998046875, 45)),
                         (0, t, 0x41e, self.hit(1501, 1502 if change == "payment" else 1500,
                                                -67., 5 if change == "type" else 10))])
            fields = FieldContacts({1500: 409})
            for i in range(len(rows)):
                fields.observe(rows, i)
            self.assertEqual(fields.pool_hits, set() if change else {(1500, 1501, t)}, change)

    def test_fish_food_lingers_only_on_the_original_field_clock_and_victim(self):
        from verify_wire_contract import FieldContacts
        for change in ("", "cast", "arm", "cancel", "victim", "gap", "school", "death"):
            rows = [(0, 1., 0x416, struct.pack(">IfffB", 1500, 0., 0., 0., int(change == "cast"))),
                    (0, 1., 0x3f2, self.spawn(410, 1500)),
                    (0, 1., 0x43e, self.grant(4000, 4000, 61, 2.2)),
                    (0, 1., 0x43e, self.grant(4000, 1500, 949, .8, 43)),
                    (0, self.at_tick(36 + (change == "arm")), 0x43e, self.grant(4000, 1500, 950, 8., 44))]
            if change == "cancel":
                rows.append((0, 7., 0x445, struct.pack(">II", 4000, 44)))
            fields = FieldContacts({1500: 409})
            for i in range(len(rows)):
                fields.observe(rows, i)
            hit = self.hit(2976, 1500, -25.5, 458)
            death = 1.7 if change == "death" else 3.9
            self.assertFalse(fields.fish_pulse(hit, self.at_tick(156), death))
            hit = self.hit(2976 + (change == "victim"), 1500, -25.5, 458, int(change != "school"))
            self.assertEqual(fields.fish_pulse(hit, self.at_tick(160 + (change == "gap")), death),
                             not change, change)

    def test_pool_repeat_needs_the_same_snap_victim_and_payment_clock(self):
        from verify_wire_contract import FieldContacts
        # Use the original ARAL 04 stun, snap, active grant and payment
        # on minion 9573. The later reentry clock is synthetic.
        fixture = Path(__file__).resolve().parents[1] / "crates/game/src/modes/aral/fixtures/lorelai_contacts.tsv"
        retail = {}
        for line in fixture.read_text(encoding="utf-8").splitlines():
            if line.startswith("4\t"):
                _, index, op, body = line.split("\t")
                retail[int(index)] = int(op, 16), bytes.fromhex(body)
        for blitz in (False, True):
            for change in ("", "cast", "arm", "stun", "snap", "owner", "victim",
                           "gap", "value", "word", "cancel", "duplicate", "school"):
                source, victim = 1502, 1501 if blitz else 9573
                word = 10 if blitz else 458
                rows = []

                def add(tick, op, body):
                    rows.append((0, self.at_tick(tick), op, body))

                add(20, 0x416, struct.pack(">IfffB", source, 0., 0., 0., int(change == "cast")))
                child, instance = 0x2a90, 0x2aa5
                spawn = bytearray(self.spawn(410, source))
                struct.pack_into(">I", spawn, 8, child)
                add(20, 0x3f2, bytes(spawn))
                add(20, 0x43e, self.grant(child, child, 61, 2.2))
                add(20, 0x43e, self.grant(child, source, 949, .8, 43))
                if blitz:
                    add(36, 0x43e, self.grant(victim, source, 23 if change == "stun" else 22, .5, 44))
                    add(36 + (change == "arm"), 0x43e, self.grant(child, source, 950, 8., instance))
                    add(36, 0x41e, self.hit(victim + (change == "snap"), source, -37.5, word))
                    payment = self.hit(victim, source, -9.5, word)
                else:
                    if change != "stun":
                        add(36, *retail[70700])
                    if change != "snap":
                        add(36, *retail[70725])
                    add(36 + (change == "arm"), *retail[70729])
                    payment = retail[70730][1]
                for step in ([46, 56] if blitz else [36, 40]):
                    add(step, 0x41e, payment)
                if change == "cancel":
                    add(60, 0x445, struct.pack(">II", child, instance))
                step = 66 if blitz else 180
                index = len(rows)
                add(step + (change == "gap"), 0x41e,
                    self.hit(victim + (change == "victim"), source + (change == "owner"),
                             -9.5 + (change == "value"), word + (change == "word"), int(change != "school")))
                if change == "duplicate":
                    add(step, 0x41e, payment)
                if not blitz:
                    for step in (184, 188):
                        add(step, 0x41e, payment)
                fields = FieldContacts({source: 409, victim: 245 if blitz else 289})
                for i in range(index):
                    fields.observe(rows, i)
                self.assertEqual(fields.repeated_pool_hit(rows, index, blitz=blitz, death=None if blitz else 4.),
                                 not change, (blitz, change))

    def test_hidden_sprint_needs_the_owner_and_viewer_in_the_same_bundle(self):
        from verify_wire_contract import AralEvidence, MATCH_VIEWER, ARAL_MODE, OP_MATCH_SETTINGS
        ev = AralEvidence([self.scene], {})
        ev.viewer = 1502
        ev.sides.update({1501: 2, 1503: 2, 1502: 1})
        ev.equipment[1501][2005] = 497
        rows = [frame(0., OP_MATCH_SETTINGS, MATCH_VIEWER.pack(1501, ARAL_MODE, 2)),
                frame(2., 0x44c, bytes.fromhex("000005dd000007d5ffffffff00000000000000000200")),
                frame(2., 0x43e, self.grant(1501, 1501, 61, 2.2)),
                frame(2., 0x43e, self.grant(1503, 1501, 282, 3., 43)),
                frame(2., 0x43e, self.grant(1501, 1501, 282, 3., 44))]
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            seats = root / "outcome-seats"
            seats.mkdir()
            owner = seats / "1501.vgr"
            viewer = root / "live.vgr"
            viewer.write_bytes(frame(0., OP_MATCH_SETTINGS, MATCH_VIEWER.pack(1502, ARAL_MODE, 1)))
            for skip in [None, *range(len(rows))]:
                owner.write_bytes(b"".join(r for i, r in enumerate(rows) if i != skip))
                hashes = [""] * 6
                for index, path in [(1, owner), (2, viewer)]:
                    hashes[index] = hashlib.sha256(path.read_bytes()).hexdigest()
                (seats / "index.json").write_text(json.dumps(dict(viewer=1502, seat_sha256=hashes)))
                self.assertEqual(ev.seat_sprint(root, 1501, 1., 6.), 9. if skip is None else 0., skip)
                self.assertEqual(ev.seat_sprint(root, 1501, 1., 4.), 0.)
                owner.write_bytes(b"".join(rows) + rows[0])
                self.assertEqual(ev.seat_sprint(root, 1501, 1., 6.), 0.)

    def test_platform_tail_needs_consecutive_full_pulses_and_regen(self):
        # b98d3255 #762..63, #766..67, in native and padded VGR form.
        for change in ("", "padded", "missing", "duration", "cancel", "pair", "handle",
                       "flags", "cadence", "speed", "expired"):
            actor = bytearray(hero(913, 1504, 2, 20))
            struct.pack_into(">f", actor, HERO_MOVE_SPEED_OFFSET, 7.1)
            data = frame(*self.scene[1:]) + frame(0., 0x3f3, actor)
            for j, t in enumerate((39.4 if change == "cadence" else 39.5, 40.)):
                if not j and change == "missing":
                    continue
                handle = 42 if change == "handle" else 42 + j
                data += frame(t, 0x43e, self.grant(1504, 1504, 254, 19. if change == "duration" else 20., handle))
                regen = self.grant(1504, 1504, 173 if change == "pair" else 174, 1.5, 51+j)
                regen += struct.pack(">H10xH4x", 1, 453 if change == "flags" else 452)
                data += frame(t, 0x43f, regen.ljust(38, b"\0") if change == "padded" else regen)
            if change == "cancel":
                data += frame(41., 0x445, struct.pack(">II", 1504, 43))
            start = 61. if change == "expired" else 56.
            data += frame(start, 0x42e, struct.pack(">Iff", 1504, 0., 0.))
            data += frame(start+3., 0x42e, struct.pack(">Iff", 1504, 23. if change == "speed" else 22.7, 0.))
            result = replay_chunks(data, source="manifest:casual_aral")
            self.assertEqual(result["metrics"]["movement"]["walk_segments_evaluated"], 1, change)
            self.assertEqual(result["checks"]["abs_walk_speed_within_cap"]["pass"],
                             change in ("", "padded"), change)

    def test_first_pad_pulse_requires_a_matching_respawn_and_both_regen_grants(self):
        # 8454884c #11591..93 and #11675..77. One pulse without
        # the preceding respawn is already a negative case above.
        actor = bytearray(hero(913, 1505, 1, 21))
        struct.pack_into(">f", actor, HERO_MOVE_SPEED_OFFSET, 7.1)
        opening = frame(*self.scene[1:]) + frame(0., 0x3f3, actor)
        grants = [
            (39.5, 0x432, "000005e1c29a0f5c3fa66666bff851ec000000000000"),
            (39.5, 0x43f, "000005e1000005e14000000012dc00fb00070000000000000000000000000000000000000000"),
            (39.5, 0x43f, "000005e1000005e13e00000012dd00ae00010000000000000000000001c40000000000000000"),
            (40., 0x43e, "000005e1000005e13e00000012eb0079000000000000"),
            (40., 0x43e, "000005e1000005e14d00000012ed00fe000000000000"),
            (40., 0x43f, "000005e1000005e13e00000012ec00ae00010000000000000000000001c40000000000000000"),
        ]

        def check(rows, expected, *, end=22.7, extra=b""):
            data = opening + b"".join(frame(*row) for row in rows) + extra
            data += frame(56., 0x42e, struct.pack(">Iff", 1505, 0., 0.))
            data += frame(59., 0x42e, struct.pack(">Iff", 1505, end, 0.))
            result = replay_chunks(data, source="manifest:casual_aral")
            self.assertEqual(result["metrics"]["movement"]["walk_segments_evaluated"], 1)
            self.assertEqual(result["checks"]["abs_walk_speed_within_cap"]["pass"], expected)

        rows = [(t, op, bytes.fromhex(b)) for t, op, b in grants]
        check(rows, True)
        check(rows, False, end=23.)
        check(rows, False, extra=frame(41., 0x445, struct.pack(">II", 1505, 0x12ed)))
        check([(39.4 if t == 39.5 else t, op, b) for t, op, b in rows], False)
        for i, offsets in enumerate(([3, 7], [7, 8, 15, 17], [3, 8, 15, 29],
                                     [3, 8, 15], [7, 8, 13, 15], [7, 15, 29])):
            check(rows[:i]+rows[i+1:], False)
            t, op, body = rows[i]
            for offset in offsets:
                bad = bytearray(body)
                bad[offset] ^= 1
                check(rows[:i]+[(t, op, bad)]+rows[i+1:], False)

    def test_rally_walk_cap_requires_paired_pulses_across_the_whole_segment(self):
        # b98d3255 #17472..74 and #17508..10: 043e ally, then Inara.
        for change in ("", "hero", "team", "missing", "cadence", "duration", "handle",
                       "source", "first", "last", "speed", "stat", "cancel"):
            actor = bytearray(hero(243, 1505, 1, 18))
            struct.pack_into(">f", actor, HERO_MOVE_SPEED_OFFSET, 7.6 if change == "stat" else 5.6)
            source = hero(259 if change == "hero" else 440, 1503, 2 if change == "team" else 1, 17)
            rows = [frame(*self.scene[1:]), frame(0., 0x3f3, actor), frame(0., 0x3f3, source)]
            for j in range(5):
                t = 39.95 + j * .2
                if j == 2 and change == "cadence":
                    t += .05
                duration = 7. if j == 2 and change == "duration" else 8.
                if (j, change) not in ((0, "first"), (4, "last")):
                    rows.append(frame(t, 0x43e, self.grant(1505, 1503, 1164, duration, 42 + j*4)))
                    if j != 2 or change != "missing":
                        rows.append(frame(t, 0x43e, self.grant(
                            1503, 1505 if j == 2 and change == "source" else 1503, 1164, duration,
                            55 if j == 2 and change == "handle" else 43 + j*4)))
                if j == 0:
                    rows.append(frame(40., 0x42e, struct.pack(">Iff", 1505, 0., 0.)))
                if j == 2 and change == "cancel":
                    rows.append(frame(40.4, 0x445, struct.pack(">II", 1505, 50)))
            rows.append(frame(40.75, 0x42e, struct.pack(">Iff", 1505, 6.2 if change == "speed" else 5.7, 0.)))
            result = replay_chunks(b"".join(rows), source="manifest:casual_aral")
            self.assertEqual(result["metrics"]["movement"]["walk_segments_evaluated"], 1, change)
            self.assertEqual(result["checks"]["abs_walk_speed_within_cap"]["pass"], not change, change)

    def test_aral_correction_on_unfinished_pursuit_keeps_the_walk_clock(self):
        # 8454884c #7388..89, #7421, #7472. The intervening fix is on
        # the old path. Supply a 20 Hz clock and a measured final position.
        for change in ("", "order", "anchor", "off_path", "reached", "reverse", "speed"):
            with self.subTest(change=change):
                actor = bytearray(hero(440, 1504, 1, 20))
                struct.pack_into(">f", actor, HERO_MOVE_SPEED_OFFSET, 6.3)
                order = bytes.fromhex("14c102591b3d192e1f4111d2f001")
                fix = bytes.fromhex("000005e0c1223de741135c870000")
                extension = bytes.fromhex("14c0b775cd3d192e1f410f999f01")
                if change == "off_path":
                    fix = struct.pack(">Iff", 1504, -10.14, 9.6)
                rows = [frame(*self.scene[1:]), frame(0., 0x3f3, actor)]
                if change != "order":
                    rows.append(frame(40., 0x3f9, order))
                if change != "anchor":
                    rows.append(frame(40., 0x42e, bytes.fromhex("000005e0c1407d9b4114d1d10000")))
                rows.extend([
                    frame(40.3, 0x42e, fix),
                    frame(40.6 if change == "reached" else 40.5, 0x3f9,
                          order if change == "reverse" else extension),
                    frame(41., 0x42e, struct.pack(">Iff", 1504, -4.6 if change == "speed" else -5.9, 9.)),
                ])
                result = replay_chunks(b"".join(rows), source="manifest:casual_aral")
                self.assertEqual(result["metrics"]["movement"]["walk_segments_evaluated"], 1)
                for name in ("walk_speed_excess_lt_10pct", "abs_walk_speed_within_cap"):
                    self.assertEqual(result["checks"][name]["pass"], not change)

    def test_turning_pursuit_requires_matching_owner_orders_fixes_and_attack(self):
        ev = wire.AralEvidence([self.scene], {1503: 440, 3779: 287})
        ev.sides[1503] = 2
        first = (40., 20., 0., "042E", 5.)
        fix = (41., 16., 1., "042E", 5.)
        last = (42., 12., 1., "042E", 5.)
        moves = [(40., 0x3f9, 10., 3.), (41.5, 0x3f9, 5., 0.)]
        records = [
            frame(0., wire.OP_MATCH_SETTINGS, wire.MATCH_VIEWER.pack(1503, wire.ARAL_MODE, 2)),
            frame(40., 0x3f9, struct.pack(">BfffB", 19, 10., 0., 3., 1)),
            frame(40., 0x42e, struct.pack(">Iff", 1503, 20., 0.)),
            frame(41., 0x42e, struct.pack(">Iff", 1503, 16., 1.)),
            frame(41.5, 0x3f9, struct.pack(">BfffB", 19, 5., 0., 0., 1)),
            frame(42., 0x3fa, struct.pack(">IIfff", 1503, 3779, 12., 0., 1.)),
            frame(42., 0x42e, struct.pack(">Iff", 1503, 12., 1.)),
            frame(42., 0x415, struct.pack(">IIB", 1503, 3779, 9)),
        ]

        def accepts(packets, middle=fix):
            with patch.object(ev, "owner_stream", return_value=b"".join(packets)):
                return ev.turning_pursuit(None, 1503, 19, moves, first, middle, last)

        self.assertTrue(accepts(records))
        for j in range(len(records)):
            self.assertFalse(accepts(records[:j] + records[j+1:]), j)
        self.assertFalse(accepts(records[:4] + [frame(41.25, 0x3fb, struct.pack(">I", 1503))] + records[4:]))
        self.assertFalse(accepts(records[:-1] + [frame(42., 0x415, struct.pack(">IIB", 1503, 3778, 9))]))
        outside = records.copy()
        outside[3] = frame(41., 0x42e, struct.pack(">Iff", 1503, 16., 2.))
        self.assertFalse(accepts(outside, (41., 16., 2., "042E", 5.)))

    def test_rally_pursuit_requires_a_continuing_path_between_equal_pulses(self):
        from verify_wire_contract import AralEvidence
        # Inara, b98d3255 #17472..18701. The replay advances at 20 Hz.
        def label(tick):
            return struct.unpack(">f", struct.pack(">f", tick / 20))[0]
        for change in ("", "caster", "grant", "duration", "late", "move", "order", "pursuit"):
            ev = AralEvidence([self.scene], {1503: 245 if change == "caster" else 440})
            pulses = [(0, label(18), 0x43e, self.grant(1503, 1503, 1164, 8.)),
                      (0, label(23 if change == "late" else 22), 0x43e,
                       self.grant(1503, 1503, 1164, 7. if change == "duration" else 8., 43))]
            ev.observe(pulses, 0)
            if change != "grant":
                ev.observe(pulses, 1)
            moves = [(label(13 if change == "move" else 16), 0x3f8, 10., 11.)]
            if change == "order":
                moves.append((label(19), 0x3f9, 10., 11.))
            start = label(22 if change == "pursuit" else 21)
            self.assertEqual(ev.rally_pursuit(1503, moves, 1., start), not change, change)

    def test_fold_second_wand_after_a_miss_requires_the_unmasked_defense(self):
        # Ability__Samuel__A +2072, Miho B +2712/+2848. The first
        # projectile reaches range. Only the second accounts for this hit.
        samuel = bytearray(hero(276, 1502, 1, 19))
        struct.pack_into(">I", samuel, 566, 4)
        masked = bytearray(hero(919, 1501, 2, 18))
        struct.pack_into(">f", masked, 202, 20.)
        struct.pack_into(">f", masked, 294, 8.)
        revealed = bytearray(masked)
        struct.pack_into(">ff", revealed, 202, 42.27399444580078, 16.363636016845703)
        rows = [(68, 680., 0x3f3, bytes(samuel)), (68, 680., 0x3f3, bytes(masked))]
        for t, op, body in [
            (688.4, 0x416, "000005dec1c257e53be7a8f840c32ce101"),
            (688.45, 0x428, "000005de81077edd408000000100"),
            (688.45, 0x40f, "000010f93e3270a0c1f989540000000040bd76893f7fea133cd3e3b33f7fea133cd3e3b341f0000000621313"),
            (688.8, 0x410, "000010f9c1a9902e3f00000040c5bd6e01"),
            (688.95, 0x416, "000005ddc1f989543be7a8f840bd768901"),
            (689.05, 0x43e, "000005dd000005dd3e00000037310002"),
            (689.45, 0x42e, "000005ddc1dd9ba440c576a7"),
            (689.45, 0x40f, "000011013e3270a0c1f989540000000040bd76893f7fea133cd3e3cd3f7fea133cd3e3cd41f0000000621313"),
            (689.55, 0x40d, "000011027c33646200000000005f1313120000000000"),
            (689.55, 0x41e, "000005dd000005dec28dd52a000a0100000000000000"),
            (689.55, 0x410, "00001101c1e18b623f00000040bff23501"),
            (689.75, 0x41e, "000005dd000005dec324378300050000000000000000"),
            (689.75, 0x41e, "000005de000005de41ce45c000050000000000000000"),
        ]:
            rows.append((68, wire.binary32(t), op, bytes.fromhex(body)))
        rows.append((69, 690., 0x3f3, bytes(revealed)))

        def valid(records):
            fire = next(i for i, r in enumerate(records) if r[2] == 0x40d)
            return wire.fold_miho_volley(records, fire, 1502, 1501, -70.91633605957031, 689.75)

        self.assertTrue(valid(rows))
        self.assertFalse(valid(rows[:-1]))
        self.assertFalse(valid(rows[:8] + [(68, 689.25, 0x445, bytes.fromhex("000005dd00003731"))] + rows[8:]))
        for j, offset in enumerate((569, 294, 16, 5, 41, 3, 16, 8, 4, 42, 16, 8, 3, 13, 3, 202)):
            ci, t, op, b = rows[j]
            changed = bytearray(b)
            changed[offset] ^= 1
            self.assertFalse(valid(rows[:j] + [(ci, t, op, bytes(changed))] + rows[j+1:]), j)

    def test_fold_second_bolt_needs_distinct_payments_and_live_miho_defense(self):
        from verify_wire_contract import fold_second_bolt
        # Fold R10, offset 613. Miho was hidden in the last checkpoint.
        # Use the wire bytes independently of the decoder and ability constants.
        miho = bytearray(hero(919, 1501, 2, 18))
        struct.pack_into(">f", miho, 202, 32.727996826171875)
        samuel = bytearray(hero(276, 1502, 1, 19))
        struct.pack_into(">I", samuel, 566, 3)
        rows = [(33, 330., 0x3f3, bytes(miho))]
        for t, op, body in [
            (348.45, 0x41c, "000005ddffffffff415a2e8c08010000000000000000"),
            (350., 0x41c, "000005ddffffffff3f68ba2008010000000000000000"),
            (350., 0x434, "000005dd00000001000000000000"),
            (360., 0x3f3, samuel.hex()),
            (364.4, 0x416, "000005de41b812803be7a8f840baf66c01"),
            (364.45, 0x416, "000005dd4185b96c3be7a8f840b4b7df00"),
            (364.45, 0x428, "000005de81077edd408000000100"),
            (364.45, 0x40f, "00000d763e3270a0415b58e00000000040a650dc3f7f62d83d8dbf2e3f7f62d83d8dbf2e41f0000000621313"),
            (364.5, 0x403, "000005dd418000004185b96c3be7a8f840b4b7df0000"),
            (364.55, 0x41e, "000005dd000005dec29f8403000a0100000000000000"),
            (364.55, 0x410, "00000d7641859db43f00000040acf5d201"),
            (364.95, 0x416, "000005dd4185b96c3be7a8f840b4b7df01"),
            (365.05, 0x43e, "000005dd000005dd3e0000002ae00002"),
            (365.45, 0x416, "000005dd4185b96c3be7a8f840b4b7df03"),
            (365.45, 0x40f, "00000d813e3270a0415b58e00000000040a650dc3f7f62d83d8dbf323f7f62d83d8dbf3241f0000000621313"),
            (365.55, 0x40d, "00000d8245f6bf5800000000005f1313120000000000"),
            (365.55, 0x41e, "000005dd000005dec26f4604000a0100000000000000"),
            (365.55, 0x410, "00000d8141859db43f00000040acf5d201"),
            (365.75, 0x41e, "000005dd000005dec2ddd85200050000000000000000"),
        ]:
            when = struct.unpack(">f", struct.pack(">f", t))[0]
            rows.append((int(t // 10), when, op, bytes.fromhex(body)))

        def valid(records):
            fire = next(i for i, row in enumerate(records) if row[2] == 0x40d)
            return fold_second_bolt(records, fire, 1502, 1501, -59.81837463378906, 365.75)

        self.assertTrue(valid(rows))
        for j, offset in enumerate([202, 8, 13, 7, 569, 16, 16, 5, 42, 8, 8, 3, 16, 8, 16, 41, 16, 8, 3, 13]):
            with self.subTest(index=j):
                body = bytearray(rows[j][3])
                body[offset] ^= 1
                changed = rows.copy()
                changed[j] = (*rows[j][:3], bytes(body))
                self.assertFalse(valid(changed))
        self.assertFalse(valid(rows[:14] + [(36, 365.25, 0x445, bytes.fromhex("000005dd00002ae0"))] + rows[14:]))
        self.assertFalse(valid(rows[:17] + rows[17:18] + rows[17:]))
        self.assertFalse(valid(rows[:15] + [(36, 365.5, *rows[15][2:])] + rows[16:]))

    def test_hidden_chargers_requires_the_same_live_grant_at_reveal(self):
        from verify_wire_contract import AralEvidence, MATCH_VIEWER, ARAL_MODE, OP_MATCH_SETTINGS
        # ff8a37e1 #62051 and #73938..39. Model a reveal 2.5 s into the sprint.
        for change in ("", "item", "activation", "source", "duration", "end", "hash", "visibility",
                       "restore", "missing", "remaining", "expired", "fog", "definition"):
            with self.subTest(change=change), TemporaryDirectory() as tmp:
                ev = AralEvidence([self.scene], {})
                ev.viewer, ev.viewer_team = 1500, 1
                ev.sides.update({1500: 1, 1502: 2})
                ev.hidden.add(1502)
                ev.lost_sight[1502] = 3. if change == "fog" else 1.
                item = bytes.fromhex("000005de000001ea000007d90000")
                ev.observe([(0, 0., 0x43d, item)], 0)
                if change == "item":
                    ev.equipment[1502][2009] = 489
                owner = frame(0., OP_MATCH_SETTINGS, MATCH_VIEWER.pack(1502, ARAL_MODE, 2))
                if change != "activation":
                    owner += frame(2., 0x44c, bytes.fromhex("000005de000007d9ffffffff00000000000000000200"))
                grant = bytearray.fromhex("000005de000005de4200000033240119000000000000")
                if change in ("source", "duration", "definition"):
                    grant[{"source": 7, "duration": 8, "definition": 15}[change]] ^= 1
                owner += frame(2., 0x43e, bytes(grant))
                if change == "end":
                    owner += frame(3., 0x445, struct.pack(">II", 1502, 0x3324))
                at = 5. if change == "expired" else 4.5
                rows = [(0, at, 0x42e, struct.pack(">Iff", 1502, 10., 2.))]
                if change != "missing":
                    rows.append((0, at, 0x43e, self.grant(1502, 1502, 281, .55 if change == "remaining" else .5,
                                                          0x3324 + (change == "restore"))))
                rows.append((0, at, 0x42b, struct.pack(">I4B", 1502, 1, 1, change != "visibility", 0)))
                root = Path(tmp)
                seats = root / "outcome-seats"
                seats.mkdir()
                viewer = root / "live.vgr"
                viewer.write_bytes(b"".join(frame(*row[1:]) for row in rows))
                (seats / "1502.vgr").write_bytes(owner)
                hashes = [""] * 6
                hashes[0] = hashlib.sha256(viewer.read_bytes()).hexdigest()
                hashes[2] = "" if change == "hash" else hashlib.sha256(owner).hexdigest()
                (seats / "index.json").write_text(json.dumps(dict(viewer=1500, seat_sha256=hashes)))
                ev.recover_sprint(viewer, rows, 0)
                self.assertEqual(ev.sprint_distance(1502, 1., 6.), 0. if change else 7.5)

    def test_hidden_sprint_history_only_crosses_an_unbroken_masked_checkpoint(self):
        from verify_wire_contract import AralEvidence, MATCH_VIEWER, ARAL_MODE

        # A 282 cast at 839.65 spans the seek at 840. The owner was
        # last hidden at 838.25, before the seat's six player declarations.
        header = MATCH_VIEWER.pack(1503, ARAL_MODE, 1)
        for change in ("", "viewer", "team", "chunk", "gap", "roster", "visible", "no loss", "scene"):
            spawn = bytearray(hero(269, 1502, 2, 19))
            spawn[714], spawn[723] = 1, 15
            spawn[722] = int(change == "visible")
            previous = 82 if change == "chunk" else 83
            when = struct.unpack(">f", struct.pack(">f", 839.9 if change == "gap" else 839.95))[0]
            new = MATCH_VIEWER.pack(1500 if change == "viewer" else 1503, ARAL_MODE, 2 if change == "team" else 1)
            rows = [
                (previous, 830., 0x3e9, header),
                (previous, 830., 0x3f3, hero(269, 1502, 2, 19)),
                (previous, 838.25, 0x42b, struct.pack(">I4B", 1502, 1, 1, change == "no loss", 0)),
                (previous, when, 0x41d, bytes(14)),
                *[(84, 840., 0x3ee, bytes(216))] * (5 if change == "roster" else 6),
                (84, 840., 0x3e9, new),
                (84, 840., 0x46f, bytes(70) if change == "scene" else self.scene[3]),
                (84, 840., 0x3f3, bytes(spawn)),
                (84, 840., 0x470, b"\0"),
            ]
            ev = AralEvidence(rows, {})
            for i in range(len(rows)):
                ev.observe(rows, i)
            self.assertEqual(ev.lost_sight, {} if change else {1502: 838.25}, change)

    def sprint_views(self, item, sequence, rows, change, *, lane=None):
        from verify_wire_contract import AralEvidence, MATCH_VIEWER, ARAL_MODE, OP_MATCH_SETTINGS
        ev = AralEvidence([self.scene], {})
        ev.viewer, ev.viewer_team = 1500, 1
        ev.sides.update({1500: 1, 1502: 2, 1504: 2, 1505: 2})
        ev.equipment[1502][2006] = 499 if change == "item" else item
        ev.hidden.update((1502, 1504))
        ev.lost_sight.update({1502: 2.5 if change == "fog" else 1., 1504: 1.})
        activation = frame(2., 0x44c, struct.pack(">III8xH", 1502, 2006, 0xffffffff, 0x200))
        streams = {}
        for actor in (1502, 1504, 1505):
            data = frame(0., OP_MATCH_SETTINGS, MATCH_VIEWER.pack(actor, ARAL_MODE, 2))
            data += frame(0., 0x3f3, hero(440, 1502, 2, 17))
            if lane:
                data += frame(1., 0x3f2, lane)
                if change == "destroyed" and actor == 1505:
                    data += frame(1.5, OP_DESTROY_ENTITY, struct.pack(">I", 4000))
            if change == "order" and actor == 1505:
                sequence = sequence.replace(struct.pack(">Bff", 35, -17., 6.5),
                                            struct.pack(">Bff", 35, -16., 6.5))
            streams[actor] = data + activation + sequence
        if change == "missing":
            del streams[1504]
        if change == "disagree":
            streams[1505] = streams[1505][:-1]
        if change == "cancel":
            streams[1502] += frame(3., 0x445, struct.pack(">II", 1502, 42))
        with patch.object(ev, "owner_stream", side_effect=lambda _, actor: streams.get(actor)):
            ev.recover_sprint(None, rows, 0)
        return ev.sprint_intervals

    def test_split_sprint_requires_a_witnessed_same_tick_self_grant(self):
        # ff8a37e1 #17048..49, #62051 and b98d3255 #29166..67.
        for item, df, duration in [(489, 280, 2.), (490, 281, 3.)]:
            for change in ("", "item", "fog", "missing", "disagree", "cancel", "duration",
                           "source", "late", "unknown", "sight", "early"):
                if df == 280:
                    seq = frame(2., 0x3f2, self.spawn(288, 0))
                    seq += frame(2., 0x43e, self.grant(4000, 4000, 124, -1., 44))
                    seq += frame(2., 0x3f8, struct.pack(">Bff", 17, 1., 1.))
                else:
                    seq = frame(2., 0x43e, self.grant(1501, 1501, 61, 2.2, 44))
                if change == "unknown":
                    seq += frame(2., 0x416, bytes(17))
                grant = self.grant(1502, 1504 if change == "source" else 1502, df,
                                   1. if change == "duration" else duration)
                seq += frame(2.05 if change == "late" else 2., 0x43e, grant)
                at = 3. if change == "early" else 6.
                rows = [(0, at, 0x42e, struct.pack(">Iff", 1502, 1., 1.)),
                        (0, at, 0x42b, struct.pack(">I4B", 1502, 1, change != "sight", 1, 0))]
                intervals = self.sprint_views(item, seq, rows, change)
                self.assertEqual(intervals[1502], set() if change else {(2., 2. + duration, df)},
                                 (df, change))

    def test_journey_activation_across_two_orders_requires_one_shared_waypoint(self):
        # ff8a37e1 #62051, Kindred 280. An unrelated order is not proof.
        for change in ("", "item", "fog", "missing", "disagree", "cancel", "point",
                       "source", "slot", "padding", "duration", "clock", "nan"):
            seq = frame(2., 0x3f8, struct.pack(">Bff", 18 if change == "slot" else 17, 3., 1.))
            order = struct.pack(">Bff", 28,
                                math.nan if change == "nan" else 3., 1. + (change == "point"))
            seq += frame(2., 0x3f8, order + bytes([change == "padding"]) + bytes(4))
            seq += frame(2.05 if change == "clock" else 2., 0x43e, self.grant(
                1502, 1504 if change == "source" else 1502, 280, 1. if change == "duration" else 2.))
            rows = [(0, 6., 0x42e, struct.pack(">Iff", 1502, 1., 1.)),
                    (0, 6., 0x42b, struct.pack(">I4B", 1502, 1, 1, 1, 0))]
            intervals = self.sprint_views(489, seq, rows, change)
            self.assertEqual(intervals[1502], set() if change else {(2., 4., 280)}, change)

    def test_journey_across_different_waypoints_requires_three_matching_lane_views(self):
        # Kindred 280 +50672, entity manifest 489. ARAL 1103a103
        # owner #52517..20, allies #52516..19 and #52507..10.
        for change in ("", "item", "missing", "order", "disagree", "destroyed",
                       "owned", "template", "slot", "duration", "cancel", "fog", "source"):
            with self.subTest(change=change):
                lane = self.spawn(301 if change == "template" else 289, 1502 if change == "owned" else 0)
                seq = frame(2., 0x3f8, struct.pack(">Bff", 17, 0., 5.))
                seq += frame(2., 0x3f8, struct.pack(">Bff", 36 if change == "slot" else 35, -17., 6.5))
                seq += frame(2., 0x43e, self.grant(1502, 1504 if change == "source" else 1502,
                                                  280, 1. if change == "duration" else 2.))
                rows = [(0, 6., 0x42e, struct.pack(">Iff", 1502, 1., 1.)),
                        (0, 6., 0x42b, struct.pack(">I4B", 1502, 1, 1, 1, 0))]
                intervals = self.sprint_views(489, seq, rows, change, lane=lane)
                self.assertEqual(intervals[1502], set() if change else {(2., 4., 280)})

    def test_chargers_across_allied_sight_requires_complete_masks_and_independent_walk(self):
        # ff8a37e1 #6165..72 and #73938..39. Mirror the sight channels for team two.
        for change in ("", "item", "fog", "missing", "disagree", "cancel", "source",
                       "duration", "actor", "channel", "mask", "walk", "nan", "tick", "grant"):
            with self.subTest(change=change):
                sequence = b""
                for channel in (0, 1, 3, 4, 5, 6, 7):
                    mask = int(channel == 1 and change != "mask")
                    body = struct.pack(">I4B", 1502 if change == "actor" else 1504,
                                       2 if change == "channel" and channel == 3 else channel, 1, mask, 0)
                    sequence += frame(2., 0x42b, body)
                sequence += frame(2., 0x3f8, struct.pack(">Bff", 17 if change == "walk" else 31,
                                                         math.nan if change == "nan" else 5., 2.))
                grant = self.grant(1502, 1504 if change == "source" else 1502,
                                   280 if change == "grant" else 281, 2. if change == "duration" else 3.)
                sequence += frame(2.05 if change == "tick" else 2., 0x43e, grant)
                rows = [(0, 6., 0x42e, struct.pack(">Iff", 1502, 33., 5.)),
                        (0, 6., 0x42b, struct.pack(">I4B", 1502, 1, 1, 1, 0))]
                intervals = self.sprint_views(490, sequence, rows, change)
                self.assertEqual(intervals[1502], set() if change else {(2., 5., 281)})

    def test_war_treads_requires_each_staggered_reveal_and_tick_remainder(self):
        # 8454884c #94356..64 includes the lane grant as well as heroes.
        for change in ("", "item", "fog", "missing", "disagree", "cancel", "handle",
                       "remaining", "lane", "tick", "sight", "source"):
            seq = frame(2., 0x43e, self.grant(1502, 1502, 61, 2.2, 41))
            for actor, handle in [(4000, 43), (1502, 42), (1504, 44)]:
                seq += frame(2., 0x43e, self.grant(actor, 1502, 282, 3., handle))
            at, later = struct.unpack(">ff", struct.pack(">ff", 4.9, 5. if change == "tick" else 4.95))
            rows = [(0, at, 0x42e, struct.pack(">Iff", 1502, 10., 2.)),
                    (0, at, 0x43e, self.grant(1502, 1502, 282, .2 if change == "remaining" else .1)),
                    (0, at, 0x43e, self.grant(4000, 1502, 282, .1, 45 if change == "lane" else 43)),
                    (0, at, 0x42b, struct.pack(">I4B", 1502, 1, 1, 1, 0)),
                    (0, later, 0x42e, struct.pack(">Iff", 1504, 11., 2.)),
                    (0, later, 0x43e, self.grant(1504, 1504 if change == "source" else 1502,
                                               282, .05, 45 if change == "handle" else 44)),
                    (0, later, 0x42b, struct.pack(">I4B", 1504, 1, change != "sight", 1, 0))]
            intervals = self.sprint_views(497, seq, rows, change)
            for actor, end in [(1502, at), (1504, later)]:
                self.assertEqual(intervals[actor], set() if change else {(2., end, 282)}, change)

    def test_owner_war_treads_predicts_only_a_witnessed_sprint(self):
        from verify_wire_contract import AralDeparture, AralEvidence

        for change in ("", "aligned", "owner", "item", "duration", "reveal", "handle", "time", "padding"):
            ev = AralEvidence([self.scene], {})
            ev.equipment[1500][2005] = 490 if change == "item" else 497
            activation = bytes.fromhex("000005dc000007d5ffffffff000000000000000002")
            activation += {"aligned": b"\0", "padding": b"\1"}.get(change, b"")
            rows = [
                (0, 239., 0x44c, activation),
                (0, 239., 0x43e, self.grant(1500, 1500, 62 if change == "reveal" else 61, 2.2, 2869)),
                (0, 239., 0x3f8, bytes.fromhex("1f4077dbfc4014c8c4")),
                (0, 239., 0x43e, self.grant(2816, 1500, 282, 3., 16438)),
                (0, 239.05 if change == "time" else 239., 0x43e,
                 self.grant(1500, 1501 if change == "owner" else 1500, 282,
                            2. if change == "duration" else 3., 16438 if change == "handle" else 16442)),
            ]
            boost = AralDeparture()
            if ev.owner_war_treads(rows, 4):
                boost.apply(16442, 282, 239., 3.)
            self.assertEqual(boost.distance(239., 243.), 9. if change in ("", "aligned") else 0., change)

    def test_expired_solo_war_treads_requires_three_matching_seats(self):
        from unittest.mock import patch
        from verify_wire_contract import AralEvidence, MATCH_VIEWER, ARAL_MODE, OP_MATCH_SETTINGS

        # ff8a37e1 #78343, owner-only 282 following the 61 grant.
        activation = frame(2., 0x44c, bytes.fromhex("000005de000007d6ffffffff00000000000000000200"))
        first = frame(2., 0x43e, bytes.fromhex("000005de000005de4066000018cb003d000000000000"))
        speed = frame(2., 0x43e, bytes.fromhex("000005de000005de42000000dacb011a000000000000"))
        for change in ("", "viewer", "missing", "item", "order", "handle", "cancel", "early", "source"):
            ev = AralEvidence([self.scene], {})
            ev.viewer, ev.viewer_team = 1500, 1
            ev.sides.update({1500: 1, 1502: 2, 1504: 2, 1505: 2})
            ev.equipment[1502][2006] = 490 if change == "item" else 497
            ev.hidden.add(1502)
            ev.lost_sight[1502] = 1.
            streams = {}
            for actor in (1502, 1504, 1505):
                viewer = 1502 if change == "viewer" and actor == 1504 else actor
                data = frame(0., OP_MATCH_SETTINGS, MATCH_VIEWER.pack(viewer, ARAL_MODE, 2))
                pair = first + speed
                if actor == 1505:
                    if change == "order":
                        pair = speed + first
                    if change == "source":
                        pair = first + frame(2., 0x43e, self.grant(1502, 1505, 282, 3., 0xdacb))
                    if change == "handle":
                        pair = first + frame(2., 0x43e, self.grant(1502, 1502, 282, 3., 0xdacc))
                streams[actor] = data + activation + pair
            if change == "missing":
                del streams[1504]
            if change == "cancel":
                streams[1502] += frame(4., 0x445, struct.pack(">II", 1502, 0xdacb))
            at = 4.5 if change == "early" else 6.
            rows = [(0, at, 0x42e, struct.pack(">Iff", 1502, 10., 2.)),
                    (0, at, 0x42b, struct.pack(">I4B", 1502, 1, 1, 1, 0))]
            with patch.object(ev, "owner_stream", side_effect=lambda _, actor: streams.get(actor)):
                ev.recover_sprint(None, rows, 0)
            self.assertEqual(ev.sprint_intervals[1502], set() if change else {(2., 5., 282)}, change)

    def test_hidden_sprints_require_matching_activations_durations_and_reveals(self):
        from verify_wire_contract import AralEvidence, MATCH_VIEWER, ARAL_MODE, OP_MATCH_SETTINGS
        # Self activation in ff8a37e1 #17048..49, team grant order in
        # 8454884c #94356..64. Replay both views with their original handles.
        for team in (False, True):
            mutations = ["", "owner", "hash", "viewer", "item", "handle", "action",
                         "duration", "source", "visibility", "fog", "cancel"]
            mutations += ["restore", "remaining", "ally", "missing"] if team else ["slot", "early"]
            for change in mutations:
                with self.subTest(team=team, change=change), TemporaryDirectory() as tmp:
                    ev = AralEvidence([self.scene], {})
                    ev.viewer, ev.viewer_team = 1502, 1
                    ev.sides.update({1501: 2, 1503: 1 if change == "ally" else 2, 1502: 1})
                    ev.hidden.add(1501)
                    ev.lost_sight[1501] = 2.5 if change == "fog" else 1.
                    ev.equipment[1501][2005] = 499 if change == "item" else (497 if team else 489)
                    owner = frame(0., OP_MATCH_SETTINGS,
                                  MATCH_VIEWER.pack(1501, ARAL_MODE, 1 if change == "owner" else 2))
                    owner += frame(0., 0x3f3, hero(440, 1501, 2, 17))
                    if change != "action":
                        owner += frame(2., 0x44c, struct.pack(">III8xH", 1501,
                                       2006 if change == "handle" else 2005, 0xffffffff, 0x200))
                    if team:
                        owner += frame(2., 0x43e, self.grant(1501, 1501, 61, 2.2))
                        owner += frame(2., 0x43e, self.grant(3300, 1501, 282, 3., 43))
                        owner += frame(2., 0x43e, self.grant(1503, 1501, 282, 3., 44))
                    else:
                        owner += frame(2., 0x3f8, struct.pack(">Bff", 16 if change == "slot" else 17, 5., 2.))
                    duration = 1. if change == "duration" else (3. if team else 2.)
                    owner += frame(2., 0x43e, self.grant(1501, 1502 if change == "source" else 1501,
                                                        282 if team else 280, duration, 45))
                    if change == "cancel":
                        owner += frame(3., 0x445, struct.pack(">II", 1501, 45))
                    at = 3.5 if change == "early" else 4.
                    rows = [(0, at, 0x42e, struct.pack(">Iff", 1501, 10., 2.))]
                    if team:
                        for recipient, handle in [(1501, 45), (1503, 44), (3300, 43)]:
                            if change == "missing" and recipient == 1503:
                                continue
                            grant = self.grant(recipient, 1501, 282, 1.05 if change == "remaining" else 1.,
                                               handle + (change == "restore"))
                            rows.append((0, at, 0x43e, grant))
                    rows.append((0, at, 0x42b, struct.pack(">I4B", 1501, 1, 1, change != "visibility", 0)))
                    root = Path(tmp)
                    seats = root / "outcome-seats"
                    seats.mkdir()
                    viewer = root / "live.vgr"
                    viewer.write_bytes(b"".join(frame(*r[1:]) for r in rows))
                    (seats / "1501.vgr").write_bytes(owner)
                    hashes = [""] * 6
                    hashes[1] = "" if change == "hash" else hashlib.sha256(owner).hexdigest()
                    hashes[2] = "" if change == "viewer" else hashlib.sha256(viewer.read_bytes()).hexdigest()
                    (seats / "index.json").write_text(json.dumps(dict(viewer=1502, seat_sha256=hashes)))
                    ev.recover_sprint(viewer, rows, 0)
                    self.assertEqual(ev.sprint_distance(1501, 1., 6.), 0. if change else (6. if team else 4.))
                    self.assertEqual(ev.sprint_distance(1503, 2.5, 3.), 1.5 if team and not change else 0.)
                    self.assertEqual(ev.sprint_distance(1501, 4., 6.), 0.)

    def test_orphan_breakdown_retains_duplicate_and_unseen_advisories(self):
        from verify_wire_contract import buff_lifecycle_check
        end = struct.pack(">II", 1500, 42)
        result = buff_lifecycle_check([(0, 0., 0x43e, self.grant(1500, 1500, 747, 4.4)),
                                       (0, 1., 0x445, end), (0, 1., 0x445, end),
                                       (0, 60., 0x445, struct.pack(">II", 1501, 42))])
        self.assertEqual(result["orphan_cancels_by_last_definition"], {"747": 1, "unseen": 1})
        self.assertIn("orphan_cancels=2", result["value"])
        self.assertTrue(result["advisory"])

    def test_charged_tripwire_needs_payment_stake_and_both_control_outcomes(self):
        from verify_wire_contract import FieldContacts
        # Ability__Silvernail__A rank five, TRIPWIRE_ARM_TIME = 0.4.
        for blocked in (True, False):
            changes = ["", "mode", "energy", "owner", "aim", "pfx", "charge", "time", "destroy"]
            changes += ["victim", "flyout", "position", "missing"] if blocked else ["slow", "silence"]
            for change in changes:
                rows = [
                    (0, 1., 0x41d, struct.pack(">IfBBB", 1500, -45. if change == "energy" else -50., 2, 0, 1)),
                    (0, 1., 0x416, struct.pack(">IfffB", 1500, float(change == "aim"), 0., 0., 2)),
                    (0, 1., 0x3f2, self.spawn(433, 1501 if change == "owner" else 1500)),
                    (0, 1., 0x419, struct.pack(">II4f", 1 if change == "pfx" else 0xf5ad877e, 1500, 0., 0., 0., 1.)),
                ]
                if blocked:
                    rows.append((0, 1., 0x41d, struct.pack(">IfBBB", 2100, -.03, 0, 0, 1)))
                rows.append((0, 1., 0x429, struct.pack(">IIIB", 1500, 2, int(change == "charge"), 1)))
                if change == "destroy":
                    rows.append((0, 1., 0x40b, struct.pack(">I", 4000)))
                t = self.at_tick(29 if change == "time" else 28)
                if blocked:
                    rows.append((0, self.at_tick(21), 0x42e, struct.pack(">Iff", 1501, float(change == "position"), 0.)))
                else:
                    rows.extend([(0, t, 0x43e, self.grant(1501, 1500, 35, 2. if change == "slow" else 1.)),
                                 (0, t, 0x43e, self.grant(1501, 1500, 32, 1. if change == "silence" else 1.5, 43))])
                rows.append((0, t, 0x41e, self.hit(1501, 1500, -102.323364)))
                if blocked:
                    rows.append((0, t, 0x440, struct.pack(">IHI", 1501, 7, 0xffffffff)))
                    if change != "missing":
                        rows.append((0, t, 0x440, struct.pack(">IHI", 1502 if change == "victim" else 1501,
                                                             8 if change == "flyout" else 7, 0xffffffff)))
                fields = FieldContacts({1500: 432})
                for i, (_, _, op, _) in enumerate(rows):
                    fields.observe(rows, i, aral=change != "mode")
                    if op == 0x41e:
                        fields.contact(rows, i)
                self.assertEqual(fields.stakes, set() if change else {(1500, 1501, t)}, (blocked, change))

    def test_last_rank_three_stake_with_two_camera_ticks(self):
        from verify_wire_contract import FieldContacts
        # ARAL 1106a106 #9322..9374. Keep the two unrelated HP ticks.
        for change in ("", "energy", "amount", "template", "repeat", "charge", "late", "silence"):
            fields = FieldContacts({1501: 432, 2093: 392, 2095: 388 if change == "template" else 392})
            rows = [
                (0, 1., 0x41d, struct.pack(">IfBBB", 1501, -45. if change == "energy" else -40., 2, 0, 1)),
                (0, 1., 0x416, struct.pack(">IfffB", 1501, 0., 0., 0., 2)),
                (0, 1., 0x3f2, self.spawn(433, 1501)),
                (0, 1., 0x419, struct.pack(">II4f", 0xf5ad877e, 1501, 0., 0., 0., 1.)),
                (0, 1., 0x41d, bytes.fromhex("0000082dbd088889000001000000")),
                (0, 1., 0x41d, struct.pack(">IfBBB", 2093 if change == "repeat" else 2095,
                                          -.03 if change == "amount" else -1/30, 0, 0, 1)),
                (0, 1., 0x429, struct.pack(">IIIB", 1501, 2, int(change == "charge"), 1)),
            ]
            at = self.at_tick(29 if change == "late" else 28)
            rows.extend([(0, at, 0x43e, self.grant(1503, 1501, 35, 1.)),
                         (0, at, 0x43e, self.grant(1503, 1501, 32, 1. if change == "silence" else 1.5, 43)),
                         (0, at, 0x41e, self.hit(1503, 1501, -95.133339))])
            for i in range(len(rows)):
                fields.observe(rows, i, aral=True)
            fields.contact(rows, len(rows)-1)
            self.assertEqual(fields.stakes, set() if change else {(1501, 1503, at)}, change)

    def test_blitz_drifting_dark_needs_owned_motion_and_paired_damage_and_healing(self):
        from verify_wire_contract import blitz_dark_pulse
        # Blitz f1fbeff7, rank four, no CP. Use an axis-aligned field.
        for change in ("", "rank", "debit", "owner", "grant", "motion", "duplicate",
                       "damage", "heal", "previous", "end", "late", "aim"):
            caster = bytearray(hero(276, 1501, 2, 18))
            victim = bytearray(hero(261, 1500, 1, 17))
            struct.pack_into(">I", caster, 570, 3 if change == "rank" else 4)
            struct.pack_into(">f", victim, 202, 53.73)
            field = bytearray(self.spawn(278, 1500 if change == "owner" else 1501))
            struct.pack_into(">f", field, 24, 1.)
            rows = [
                (0, 0., 0x3f3, caster), (0, 0., 0x3f3, victim),
                (0, .25, 0x416, struct.pack(">IfffB", 1501, -5. if change == "aim" else 5., 0., 0., 3)),
                (0, self.at_tick(12), 0x428, struct.pack(">IIfB", 1501, 0x7e077a24, 25. if change == "debit" else 26., 1)),
                (0, 1., 0x3f2, field),
                (0, 1., 0x43e, self.grant(4000, 1501, 767, 5. if change == "grant" else 6.)),
            ]
            for step in range(1, 22):
                t = self.at_tick(20 + step)
                if step % 4 == 0:
                    x = step * .14 + (change == "motion" and step == 8)
                    rows.append((0, t, 0x409, struct.pack(">IfffB", 4000, x, 0., 0., 0)))
                if change == "end" and step == 12:
                    rows.append((0, t, 0x445, struct.pack(">II", 4000, 42)))
                if step in (10, 21 if change == "late" else 20):
                    damage = -16.262278 + (change == "damage" or change == "previous" and step == 10)
                    hit = (0, t, 0x41e, self.hit(1500, 1501, damage))
                    rows.append(hit)
                    rows.append((0, t, 0x41d, struct.pack(">IfBBB", 1501, 3. if change == "heal" else 4., 0, 0, 1)))
            if change == "duplicate":
                rows.extend(rows[-2:])
            self.assertEqual(blitz_dark_pulse(rows, len(rows)-2), not change, change)

    def test_owned_fields_require_exact_cast_child_and_contact(self):
        from verify_wire_contract import FieldContacts
        for flicker in (True, False):
            for change in ("", "owner", "cast", "cooldown", "contact", "destroy"):
                key = 0x2c5dd12e if flicker else 0x5f70e4bf
                cast = struct.pack(">IfffB", 1500, float(change == "cast"), 0., 0., 0 if flicker else 2)
                child = self.spawn(394 if flicker else 433, 1501 if change == "owner" else 1500)
                rows = [(0, .75 if flicker else 1., 0x416, cast), (0, 1., 0x3f2, child)]
                if flicker:
                    rows.append((0, 1., 0x43e, self.grant(4000, 1500, 794, 2.)))
                else:
                    rows.append((0, 1., 0x419, struct.pack(">II3f", 1, 1500, 0., 0., 0.)))
                rows.append((0, 1., 0x428, struct.pack(">IIfB", 1500, key + (change == "cooldown"), 4., 1)))
                if change == "destroy":
                    rows.append((0, 1., 0x40b, struct.pack(">I", 4000)))
                contact = self.hit(1501, 1500, -70.)
                if flicker:
                    rows.extend([(0, self.at_tick(21), 0x41e, contact),
                                 (0, self.at_tick(31), 0x41e, self.hit(1501, 1500, -71.) if change == "contact" else contact)])
                else:
                    t = self.at_tick(28)
                    rows.extend([(0, t, 0x43e, self.grant(1501, 1500, 35, 1.)),
                                 (0, t, 0x43e, self.grant(1501, 1500, 32, 1.5, 42 if change == "contact" else 43)),
                                 (0, t, 0x41e, contact)])
                evidence = FieldContacts({1500: 393 if flicker else 432})
                for i, (_, _, op, _) in enumerate(rows):
                    evidence.observe(rows, i)
                    if op == 0x41e:
                        pulse = evidence.contact(rows, i)
                self.assertEqual(pulse if flicker else bool(evidence.stakes), not change, (flicker, change))

    @staticmethod
    def at_tick(tick):
        return struct.unpack(">f", struct.pack(">f", tick/20))[0]

    def test_aral_only_enemy_fog_masks_checkpoint_coordinates(self):
        from verify_wire_contract import AralEvidence
        e = AralEvidence([self.scene], {})
        e.viewer_team = 1
        body = bytearray(hero(259, 1501, 2, 17))
        body[714], body[723] = 1, 15
        self.assertTrue(e.masked_spawn(body))
        for offset in (722, 730):
            body[offset] = 1
            self.assertFalse(e.masked_spawn(body))
            body[offset] = 0
        e.viewer_team = 2
        self.assertFalse(e.masked_spawn(body))

    def test_war_treads_caster_before_allies_requires_three_matching_seats(self):
        from verify_wire_contract import AralEvidence, ARAL_MODE, MATCH_VIEWER, OP_MATCH_SETTINGS
        # Team grants in 8454884c #94356..64. In 1105a105 a creep is gone
        # when the owner is revealed, but all three hero handles survive.
        for change in ("", "slot", "duration", "wrong owner", "visibility", "handle",
                       "ally seat", "missing", "cancel", "item"):
            ev = AralEvidence([self.scene], {})
            ev.viewer, ev.viewer_team = 1504, 2
            ev.sides.update({1500: 1, 1501: 1, 1502: 1, 1504: 2})
            ev.hidden.add(1502)
            ev.lost_sight[1502] = 1.
            ev.equipment[1502][2006] = 499 if change == "item" else 497
            owner = frame(0., OP_MATCH_SETTINGS, MATCH_VIEWER.pack(1502, ARAL_MODE, 1))
            owner += frame(0., 0x3f3, hero(406, 1502, 1, 18))
            owner += frame(2., 0x44c, struct.pack(">III8xH", 1502, 2006, 0xffffffff, 0x0200))
            owner += frame(2., 0x43e, self.grant(1502, 1502, 61, 2.2, 14))
            owner += frame(2., 0x3f8, struct.pack(">Bff", 17 if change == "slot" else 18, 1., 2.))
            owner += frame(2., 0x43e, self.grant(3402, 1502, 282, 3., 15))
            streams = {}
            for actor in (1502, 1501, 1500):
                g = self.grant(actor, 1502, 282, 3., actor+10)
                streams[actor] = frame(2., 0x43e, g)
                owner += streams[actor]
            if change == "cancel":
                owner += frame(3., 0x445, struct.pack(">II", 1501, 1511))
            streams[1502] = owner
            if change == "ally seat":
                streams.pop(1500)
            rows = [(0, 4., 0x42e, struct.pack(">Iff", 1502, 1., 2.))]
            for actor in (1500, 1501, 1502):
                if change == "missing" and actor == 1501:
                    continue
                rows.append((0, 4., 0x43e, self.grant(actor, 1501 if change == "wrong owner" else 1502,
                                                      282, .95 if change == "duration" else 1.,
                                                      actor+10+(change == "handle"))))
            rows.append((0, 4., 0x42b, struct.pack(">I4B", 1502, 2, 1, change != "visibility", 0)))
            with patch.object(ev, "owner_stream", side_effect=lambda path, a: streams.get(a)):
                ev.recover_sprint(None, rows, 0)
            for actor in (1500, 1501, 1502):
                self.assertEqual(ev.sprint_distance(actor, 2., 4.), 0. if change else 6., change)

    def test_hidden_ally_sprint_needs_the_wearer_all_three_seats_and_exact_restore(self):
        from verify_wire_contract import AralEvidence, ARAL_MODE, MATCH_VIEWER, OP_MATCH_SETTINGS
        # 8454884c #94356..64 includes the wearer's 61, lane recipients
        # and a three-second 282 on a teammate with its own handle.
        for change in ("", "item", "owner", "ally", "other seat", "different grant", "cancel",
                       "late loss", "sight", "wrong caster", "wrong handle", "timer",
                       "viewer activation", "viewer grant", "viewer handle", "viewer reveal",
                       "wearer sight", "chunk"):
            ev = AralEvidence([self.scene], {})
            ev.viewer, ev.viewer_team = 1500, 1
            ev.sides.update({1500: 1, 1501: 2, 1502: 2, 1504: 2})
            ev.hidden.update((1501, 1502))
            ev.lost_sight.update({1501: 2.5 if change == "late loss" else 1., 1502: 2.5})
            ev.equipment[1502][2006] = 490 if change == "item" else 497
            activation = struct.pack(">III8xH", 1502, 2006, 0xffffffff, 0x0200)
            reveal = self.grant(1502, 1502, 61, 2.2, 14)
            wearer = self.grant(1502, 1502, 282, 3., 15)
            streams = {}
            for actor in (1501, 1502, 1504):
                stream = frame(0., OP_MATCH_SETTINGS, MATCH_VIEWER.pack(actor, ARAL_MODE, 2))
                stream += frame(2., 0x44c, activation) + frame(2., 0x43e, reveal)
                stream += frame(2., 0x43e, wearer)
                handle = 17 if actor == 1504 and change == "different grant" else 16
                stream += frame(2., 0x43e, self.grant(1501, 1502, 282, 3., handle))
                if change == "cancel":
                    stream += frame(3., 0x445, struct.pack(">II", 1501, handle))
                streams[actor] = stream
            for key, seat in (("owner", 1502), ("ally", 1501), ("other seat", 1504)):
                if change == key:
                    streams.pop(seat)
            restore = self.grant(1501, 1504 if change == "wrong caster" else 1502, 282,
                                 .95 if change == "timer" else 1., 16 + (change == "wrong handle"))
            if change == "viewer handle":
                ev.equipment[1502][2007] = 497
                activation = struct.pack(">III8xH", 1502, 2007, 0xffffffff, 0x0200)
            if change == "viewer reveal":
                reveal = self.grant(1502, 1502, 61, 2.2, 19)
            rows = [(0, 2., 0x44c, b"" if change == "viewer activation" else activation),
                    (0, 2., 0x43e, reveal),
                    (0, 2., 0x43e, b"" if change == "viewer grant" else wearer),
                    (0, 3., 0x42e, struct.pack(">Iff", 1501, 1., 2.)),
                    (0, 3., 0x42b, struct.pack(">I4B", 1501, 1, 1, change != "sight", 0)),
                    (0, 4., 0x42e, struct.pack(">Iff", 1502, 2., 3.)),
                    (int(change == "chunk"), 4., 0x43e, restore),
                    (0, 4., 0x42b, struct.pack(">I4B", 1502, 1, 1, change != "wearer sight", 0))]
            with patch.object(ev, "owner_stream", side_effect=lambda path, a: streams.get(a)):
                ev.recover_sprint(None, rows, 3)
            self.assertEqual(ev.sprint_distance(1501, 1., 5.), 0. if change else 3., change)
            self.assertEqual(ev.sprint_distance(1504, 1., 5.), 0.)

    def test_checkpoint_preserves_only_the_matching_live_timer_and_mine(self):
        from verify_wire_contract import AralEvidence
        for owner, seconds, valid in [(1500, 1.5, True), (1501, 2., False)]:
            rows = [self.scene, (0, 7.5, 0x43e, self.grant(1500, 1500, 347, 4.)),
                    (0, 8., 0x3f2, self.spawn(437, 1500)), (1, 10., *self.scene[2:]),
                    (1, 10., 0x3f2, self.spawn(437, owner)),
                    (1, 10., 0x43e, self.grant(1500, 1500, 347, seconds)),
                    (1, 11., 0x43e, self.grant(1501, 1500, 1055, 1.8)),
                    (1, 11., 0x42e, struct.pack(">Iff", 1501, 1., 2.)),
                    (1, 11., 0x43e, self.grant(1500, 1500, 1057, 3., 43)),
                    (1, 11., 0x43e, self.grant(1501, 1500, 1056, .1, 44)),
                    (1, 11., 0x41e, self.hit(1501, 1500, -50., 0x40a))]
            e = AralEvidence(rows, {1500: 436})
            for i in range(len(rows)):
                e.observe(rows, i)
            self.assertEqual(e.grants[1500, 42][2] == 4., valid)
            self.assertEqual(e.marked_hit(rows, len(rows)-1, 9.), valid)
            rows[-4] = (1, 11., 0x42e, struct.pack(">Iff", 1500, 1., 2.))
            self.assertFalse(e.marked_hit(rows, len(rows)-1, 9.))

    def test_single_rank_one_mine_contact_requires_the_predeath_trap_to_disarm(self):
        # One contact from 8033dd36 #15091..93, #15106/08/09/21,
        # with the trap ID mapped to the fixture's child.
        rows = [self.scene, (0, 8., 0x3f2, self.spawn(437, 1503))]
        rows.extend((0, 11., op, bytes.fromhex(body)) for op, body in (
            (0x43e, "000005e0000005df3e6600001712041f"),
            (0x42e, "000005e0413ee6d540cf2587"),
            (0x43e, "000005df000005df4200000017290421"),
            (0x43e, "000005e0000005df2e66000017170420"),
            (0x43e, "000005e0000005df3e000000172b003e"),
            (0x41e, "000005e0000005dfc31e4571040a0100"),
            (0x43e, "00000fa000000fa0450000001719041e"),
        ))

        def accepts(records, death=9.):
            evidence = wire.AralEvidence(records, {1503: 436})
            for i in range(8):
                evidence.observe(records, i)
            return evidence.marked_hit(records, 7, death)

        self.assertTrue(accepts(rows))
        self.assertFalse(accepts(rows, 8.))
        self.assertFalse(accepts(rows[:-1]))
        for index, offset in ((2, 8), (3, 3), (4, 7), (5, 15), (6, 9), (7, 13), (8, 3), (8, 15)):
            with self.subTest(index=index):
                self.assertFalse(accepts(IndependentLandingTests.flipped(rows, index, offset)))

    def test_binding_mine_roots_every_victim_before_its_damage_wave(self):
        from verify_wire_contract import AralEvidence
        # Retail ARAL 01 #15082..15121, 07 #50142..50157. Kindred
        # 1054 on the original trap closes the whole group.
        for change in ("", "owner", "born", "other child", "root", "anchor", "order",
                       "reaction", "mark", "instance", "word", "aftermath"):
            rows = [self.scene, (0, 10. if change == "born" else 8., 0x3f2,
                                 self.spawn(437, 1501 if change == "owner" else 1500))]
            for i, target in enumerate((3402, 1501)):
                rows.extend([
                    (0, 11., 0x43e, self.grant(target, 1500, 1055, 1.5 if change == "root" else 1.6, 10+i)),
                    (0, 11., 0x42e, struct.pack(">Iff", 1500 if change == "anchor" else target, 1., 2.)),
                    (0, 11., 0x43e, self.grant(1500, 1500, 1057, 2. if change == "reaction" else 3., 20+i)),
                ])
            impacts = []
            for i, target in enumerate((1501, 3402) if change == "order" else (3402, 1501)):
                rows.append((0, 11., 0x43e, self.grant(target, 1500, 1056, .2 if change == "mark" else .1,
                                                       20 if change == "instance" else 30+i)))
                if target == 1501:
                    rows.append((0, 11., 0x43e, self.grant(target, 1500, 62, 1.5, 40)))
                impacts.append(len(rows))
                rows.append((0, 11., 0x41e, self.hit(target, 1500, -50., 10 if change == "word" else 0x40a)))
            mine = 4001 if change == "other child" else 4000
            rows.append((0, 11., 0x43e, self.grant(mine, mine, 1054, 4. if change == "aftermath" else 5., 50)))
            e = AralEvidence(rows, {1500: 436})
            for j in range(len(rows)):
                e.observe(rows, j)
            for j in impacts:
                self.assertEqual(e.marked_hit(rows, j, 9.), not change, change)

    def test_carried_stop_needs_the_grumpjaw_pair_and_same_position(self):
        from verify_wire_contract import AralEvidence
        # Kindred 847/848, 1104a104 Grumpjaw carries Tony on the next tick.
        for change in ("", "actor", "source", "cast", "pair", "duration", "handle",
                       "late", "position", "stale", "ally", "cancel", "death"):
            tick = struct.unpack(">f", struct.pack(">f", 3.1 if change == "late" else 3.05))[0]
            rows = [self.scene,
                    (0, 3., 0x415, struct.pack(">IIB", 1504, 1505, 1 if change == "cast" else 3)),
                    (0, 3., 0x43e, self.grant(1504, 1504, 846 if change == "pair" else 847, 3., 55)),
                    (0, 3., 0x43e, self.grant(1505, 1503 if change == "source" else 1504, 848,
                                             2. if change == "duration" else 3., 55 if change == "handle" else 56)),
                    (0, tick, 0x41d, struct.pack(">IfBB4x", 1504, -50., 2, 0)),
                    (0, tick, 0x415, struct.pack(">IIB", 1504, 1505, 2)),
                    (0, tick, 0x3fb, struct.pack(">IfffB", 1505, 1., .037, 2., 0))]
            if change == "cancel":
                rows.insert(-3, (0, 3., 0x445, struct.pack(">II", 1505, 56)))
            if change == "death":
                rows.insert(-3, (0, 3., 0x430, struct.pack(">II6x", 1504, 1505)))
            e = AralEvidence(rows, {1504: 397 if change == "actor" else 396})
            e.sides = {1504: 1, 1505: 1 if change == "ally" else 2}
            positions = {1504: (2. if change == "stale" else 2.5, 1., 3. if change == "position" else 2., "042E")}
            self.assertEqual(e.devour_arrival(rows, len(rows)-1, positions), not change, change)

            rows.insert(1, (0, 1.5 if change == "stale" else 2.5, 0x403,
                            struct.pack(">Iffff", 1504, 16., 1., .037, 3. if change == "position" else 2.)))
            rows[-1:] = [
                (0, tick, 0x43e, self.grant(1505, 1504, 32, .1, 57)),
                (0, tick, 0x43e, self.grant(1505, 1504, 22, .1, 58)),
                (0, tick, 0x42e, struct.pack(">Iff", 1505, 1., 2.)),
            ]
            heroes = {1504: dict(slot=20), 1505: dict(slot=21)}
            self.assertEqual(e.devour_stun_anchor(rows, len(rows)-1, heroes), not change, change)
            if not change:
                for extra in [(0, 2.75, 0x3f9, bytes([20]) + bytes(15)),
                              (0, 2.75, 0x403, struct.pack(">Iffff", 1504, 15., 1., .037, 2.))]:
                    altered = rows[:2] + [extra] + rows[2:]
                    self.assertFalse(e.devour_stun_anchor(altered, len(altered)-1, heroes))
                for stun in [(1505, 1504, 22, .1, 57), (1505, 1504, 22, .2, 58),
                             (1505, 1504, 32, .1, 58), (1505, 1503, 22, .1, 58)]:
                    rows[-2] = (0, tick, 0x43e, self.grant(*stun))
                    self.assertFalse(e.devour_stun_anchor(rows, len(rows)-1, heroes), stun)

    def test_crystal_item_and_split_sigil_heals_need_matched_payments(self):
        for word, expected in [(1, True), (5, False)]:
            e, rows = self.evidence(260, [(1., 0x41e, self.hit(1501, 1500, -10., word)),
                                          (1., 0x41e, self.hit(1500, 0xffffffff, .5, 5, 0))])
            self.assertEqual(e.paired_heal(rows, 2), expected)
        recipients = (1501, 1502, 1500)
        for last, expected in [(44, True), (42, False)]:
            e, rows = self.evidence(269, [
                (1., 0x428, struct.pack(">IIfB", 1500, 0x589c2e36, 5., 1)),
                *((1., 0x41e, self.hit(a, 1500, .75, 5, 0)) for a in recipients),
                *((1., 0x43e, self.grant(a, 1500, 713, 2., n)) for a, n in zip(recipients, (42, 43, last))),
            ])
            self.assertEqual(e.paired_heal(rows, 4), expected)

    def test_catherine_chase_stop_requires_face_swing_and_both_reveals(self):
        for selector, expected in [(9, True), (10, True), (8, False)]:
            e, rows = self.evidence(242, [
                (1., 0x3fb, struct.pack(">I3fB", 1500, 1., 0., 2., 0)),
                (1., 0x3fa, struct.pack(">II3f", 1500, 1501, 1., 0., 2.)),
                (1., 0x415, struct.pack(">IIB", 1500, 1501, selector)),
                (1., 0x43e, self.grant(1500, 1500, 61, 2.2)),
                (1., 0x43e, self.grant(1500, 1500, 66, 2.2, 43))])
            self.assertEqual(e.attack_stop(rows, 1), expected)
            self.assertFalse(e.attack_stop(rows[:-1], 1))

    def test_cast_and_face_anchors_require_immediate_exact_witnesses(self):
        from verify_wire_contract import AralEvidence
        anchor = (1., 0x042E, struct.pack(">Iff", 1500, 1., 2.))
        face = (1., 0x03FA, struct.pack(">IIfff", 1500, 1501, 1., 0., 2.))
        play = (1., 0x0416, struct.pack(">IfffB", 1500, 7., 0., 1., 1))
        reveal = (1., 0x043E, bytes.fromhex("000005dc000005dc406600000033003d"))
        for order, after, expected in [
            (face, reveal, True), ((.95, *face[1:]), reveal, False),
            ((1., 0x03FA, struct.pack(">IIfff", 1500, 1501, 1., 0., 2.1)), reveal, False),
            (play, reveal, True), (play, (1., 0x043E, self.grant(1500, 1501, 61, 2.2)), False),
            (play, (1., 0x043E, self.grant(1500, 1500, 62, 2.2)), False),
        ]:
            with self.subTest(order=order, after=after):
                e, r = self.evidence(418, [order, anchor, after])
                self.assertEqual(e.face_anchor(r, 2) or e.cast_anchor(r, 2), expected)
                other = AralEvidence(r[1:], e.templates)
                self.assertFalse(other.face_anchor(r, 2) or other.cast_anchor(r, 2))

    def test_aral_correction_tracks_only_live_self_departure_grants(self):
        # Respawn pulses game 0 #12340, platform b98d3255 #3050.
        def drift(definition, duration, distance, *, source=1500, instance=42, cancel=False):
            actor = bytearray(hero(245, 1500, 1, 16))
            struct.pack_into(">f", actor, HERO_MOVE_SPEED_OFFSET, 4.)
            data = frame(*self.scene[1:]) + frame(0., 0x3f3, actor)
            data += frame(2., 0x43e, self.grant(1500, source, definition, duration, instance))
            if cancel:
                data += frame(2., 0x445, struct.pack(">II", 1500, instance))
            data += frame(2., 0x3f8, struct.pack(">Bff", 16, 20., 0.))
            data += frame(3., 0x42e, struct.pack(">Iff", 1500, distance, 0.))
            with TemporaryDirectory() as tmp:
                path = Path(tmp) / "aral.vgr"
                path.write_bytes(data)
                return verify_replay(path)["checks"]["hero_no_oscillation_or_large_042e_drift"]["pass"]

        for definition, duration, distance in [(253, 5., 5.845), (254, 20., 7.9)]:
            self.assertTrue(drift(definition, duration, distance))
            self.assertFalse(drift(definition, duration, distance + 1.5))
            self.assertFalse(drift(definition, duration, distance, cancel=True))
            self.assertFalse(drift(definition, duration, distance, source=1501))
            self.assertFalse(drift(definition, duration, distance, instance=0))
            self.assertFalse(drift(definition, duration + 1., distance))

    def test_platform_tail_is_local_decaying_and_does_not_stack(self):
        for source, duration, distance in [(1500, 20., 2.5), (1501, 20., 0.), (1500, 21., 0.)]:
            grant = self.grant(1500, source, 254, duration)
            e, _ = self.evidence(420, [(0., 0x043E, grant), (1., 0x043E, grant)])
            self.assertAlmostEqual(e.action_distance(1500, 16., 21.), distance)
            self.assertEqual(e.action_distance(1500, 21., 30.), 0.)

    def test_opening_seek_needs_the_live_platform_pulse_and_remaining_timer(self):
        # ARAL 1102a102, Fortress has 3.9 base + 0.5 travel + 1.7 Packmates.
        # The pre-step sample at 19.95 is 2.5 seconds past the last stop.
        def check(*, source=1500, timer=16., handle=42, distance=22.75,
                  cancel=False, pulse=True, flat=2.2, mode=self.scene[3],
                  controller=True, dismiss=True):
            def spawn(x):
                body = bytearray(hero(259, 1500, 1, 16))
                struct.pack_into(">f", body, 18, x)
                struct.pack_into(">3f", body, HERO_MOVE_SPEED_OFFSET, 3.9, flat, 0.)
                return bytes(body)

            rows = [frame(0., 0x046F, mode), frame(0., 0x03F3, spawn(63.))]
            if controller:
                rows.append(frame(0., 0x043F, self.grant(1500, 1500, 254, 20.) + struct.pack(">H16x", 1)))
            if pulse:
                rows.append(frame(16., 0x043E, self.grant(1500, source, 254, 20., 43)))
            if cancel:
                rows.append(frame(17., 0x0445, struct.pack(">II", 1500, 43)))
            rows.extend([frame(17.45, 0x042E, struct.pack(">Iff", 1500, 63., 0.)),
                         frame(17.5, 0x03F8, struct.pack(">Bff", 16, 30., 0.))])
            seek = [frame(20., 0x046F, mode), frame(20., 0x03F3, spawn(63. - distance)),
                    frame(20., 0x043E, self.grant(1500, source, 254, timer, handle))]
            if dismiss:
                seek.append(frame(20., 0x0470, b"\0"))
            with TemporaryDirectory() as tmp:
                files = [Path(tmp) / name for name in ("0.vgr", "1.vgr")]
                for path, chunk in zip(files, (rows, seek)):
                    path.write_bytes(b"".join(chunk))
                with patch("verify_wire_contract.resolve_vgr_files", return_value=("manifest:casual_aral", files)):
                    result = verify_replay(Path(tmp))
            return result["checks"]["abs_walk_speed_within_cap"]["pass"]

        self.assertTrue(check())
        for changes in [dict(source=1501), dict(timer=20.), dict(timer=15.95),
                        dict(handle=43), dict(handle=44), dict(cancel=True), dict(pulse=False),
                        dict(controller=False), dict(dismiss=False),
                        dict(mode=bytes(69)), dict(flat=.5), dict(flat=3.7),
                        dict(distance=24.)]:
            with self.subTest(**changes):
                self.assertFalse(check(**changes))

    def test_attack_anchor_requires_both_self_reveals(self):
        for actor, selector, df, allowed in [(1500, 10, 66, True), (1501, 10, 66, False),
                                              (1500, 5, 66, False), (1500, 10, 61, False)]:
            e, r = self.evidence(243, [
                (1., 0x0415, struct.pack(">IIB", 1500, 1501, selector)),
                (1., 0x042E, struct.pack(">Iff", 1500, 1., 2.)),
                (1., 0x043E, self.grant(1500, 1500, 61, 2.2)),
                (1., 0x043E, self.grant(1500, actor, df, 2.2, 43)),
            ])
            self.assertEqual(e.attack_anchor(r, 2), allowed)

    def test_slide_landing_requires_endpoint_speed_and_first_step(self):
        move = struct.pack(">IffffB", 1500, 13., 6., 0., 2., 1)
        e, _ = self.evidence(273, [(1., 0x0403, move)])
        step = struct.unpack(">f", struct.pack(">f", 1.05))[0]
        self.assertTrue(e.landing(1500, step, 1.5, 6., 2., 5.53))
        for a, t, x, d in [(1501, step, 6., 5.53), (1500, step, 6.1, 5.53),
                           (1500, step, 6., 5.86), (1500, 1., 6., 5.53)]:
            self.assertFalse(e.landing(a, t, 1.5, x, 2., d))

    def test_sight_anchor_requires_hidden_enemy_and_viewer_sight_gain(self):
        from verify_wire_contract import AralEvidence, MATCH_VIEWER, ARAL_MODE, OP_MATCH_SETTINGS
        for side, hidden, viewer, mask, expected in [
            (2, 0, 1, 1, True), (1, 0, 1, 1, False), (2, 1, 1, 1, False),
            (2, 0, 2, 1, False), (2, 0, 1, 0, False),
        ]:
            records = [(0, 0., OP_MATCH_SETTINGS, MATCH_VIEWER.pack(1500, ARAL_MODE, 1)), self.scene,
                       (0, 0., 0x03F3, hero(245, 1501, side, 17)),
                       (0, .5, 0x042B, struct.pack(">I4B", 1501, 1, 1, hidden, 0)),
                       (0, 1., 0x042E, struct.pack(">Iff", 1501, 1., 2.)),
                       (0, 1., 0x042B, struct.pack(">I4B", 1501, viewer, 1, 4, mask))]
            e = AralEvidence(records, {})
            for i in range(5):
                e.observe(records, i)
            self.assertEqual(e.sight_anchor(records, 4), expected)

    def test_chase_stop_needs_matching_face_swing_and_both_reveals(self):
        for x, target, selector, df, expected in [
            (1., 1501, 11, 66, True), (1.1, 1501, 11, 66, False), (1., 1500, 11, 66, False),
            (1., 1501, 3, 66, False), (1., 1501, 11, 61, False),
        ]:
            e, r = self.evidence(256, [
                (1., 0x03FB, struct.pack(">IfffB", 1500, 1., 0., 2., 0)),
                (1., 0x03FA, struct.pack(">IIfff", 1500, 1501, x, 0., 2.)),
                (1., 0x0415, struct.pack(">IIB", 1500, target, selector)),
                (1., 0x043E, self.grant(1500, 1500, 61, 2.2)),
                (1., 0x043E, self.grant(1500, 1500, df, 2.2, 43)),
            ])
            self.assertEqual(e.attack_stop(r, 1), expected)

    def test_alpha_followup_needs_slow_on_play_target(self):
        for target, df, expected in [(1501, 691, True), (1500, 691, False), (1501, 690, False)]:
            e, r = self.evidence(268, [
                (1., 0x0415, struct.pack(">IIB", 1500, 1501, 3)),
                (1., 0x042E, struct.pack(">Iff", 1500, 0., 1.)),
                (1., 0x043E, self.grant(1500, 1500, 61, 2.2)),
                (1., 0x043E, self.grant(1500, 1500, 66, 2.2, 43)),
                (1., 0x0445, struct.pack(">II", 1500, 12)),
                (1., 0x043E, self.grant(target, 1500, df, 1.5, 44)),
            ])
            self.assertEqual(e.attack_anchor(r, 2), expected)

    def test_polite_company_requires_the_allied_speed_and_health_grants(self):
        for team, speed, df, expected in [(1, 3.1, 632, True), (2, 3.1, 632, False),
                                           (1, -1., 632, False), (1, 3.1, 631, False)]:
            e, _ = self.evidence(279, [
                (0., 0x03F3, hero(279, 1500, 1, 16)),
                (0., 0x03F3, hero(245, 1501, team, 17)),
                (1., 0x041C, struct.pack(">IIf4B", 1501, 0xffffffff, speed, 18, 1, 0, 0)),
                (1., 0x043E, self.grant(1501, 1500, df, 2.)),
                (1., 0x043E, self.grant(1501, 1501, 21, 2., 43)),
            ])
            self.assertEqual(bool(e.sprints[1501]), expected)

    def test_blitz_pool_refresh_requires_prior_burn_and_distinct_paired_grants(self):
        # 2becf48d #4565, #4621 and #5805..06.
        for change in ("", "stale", "expired", "pool", "caster", "handle", "time", "target",
                       "payload", "chunk", "dead", "missing"):
            burns = wire.SkaarfBurns({1504: {"template": 255}, 1501: {"template": 245}})
            burns.contacts[1504, 1501] = 6.5 if change == "stale" else 9.5
            burns.observe_pool_buff(40016, 1504, 375, 492, -1, 9., None)
            burns.observe_pool_buff(40016, 1504, 375, 39, 2. if change == "expired" else 5., 9., None)
            if change == "pool":
                burns.retire_pool(40016)
            grant = self.grant(1501, 1504, 493, 4., 43 if change == "handle" else 42)
            rows = [(0, 11., 0x43f if change == "missing" else 0x43e, grant)]
            if change == "dead":
                rows.append((0, 11.1, 0x430, struct.pack(">II", 1501, 1504)))
            second = self.grant(1501 + (change == "target"), 1504 + (change == "caster"), 493, 4., 43)
            rows.append((int(change == "chunk"), self.at_tick(224 + (change == "time")), 0x43f,
                         second + bytes(17) + bytes([change == "payload"])))
            burns.blitz_refresh(rows, len(rows)-1, 10.)
            self.assertEqual(burns.active(1504, 1501, 15.), not change, change)

    def test_expired_war_treads_requires_all_three_synchronized_seats(self):
        # 8454884c #94356..64 includes lane units in the group.
        for change in ("", "item", "late", "early", "ally", "missing", "seat", "handle", "cancel"):
            e, _ = self.evidence(244, [])
            e.viewer, e.viewer_team = 1500, 1
            team = (1502, 1504, 1505)
            e.sides.update(dict.fromkeys(team, 2))
            e.equipment[1502][2006] = 497 + (change == "item")
            e.lost_sight.update(dict.fromkeys(team, 1.))
            if change == "late":
                e.lost_sight[1505] = 2.5
            streams = {}
            for a in team:
                viewer = 1502 if change == "seat" else a
                data = frame(0., wire.OP_MATCH_SETTINGS, wire.MATCH_VIEWER.pack(viewer, wire.ARAL_MODE, 2))
                data += frame(0., 0x3f3, hero(275, 1502, 2, 17))
                data += frame(2., 0x44c, struct.pack(">III8xH", 1502, 2006, 0xffffffff, 0x200))
                data += frame(2., 0x43e, self.grant(1502, 1502, 61, 2.2, 41))
                for handle, dest in enumerate((2001, 1504, 1505, 1502), 42):
                    if dest == 1505 and change == "ally":
                        continue
                    if a == 1504 and change == "handle":
                        handle += 10
                    data += frame(2., 0x43e, self.grant(dest, 1502, 282, 3., handle))
                if change == "cancel":
                    data += frame(3., 0x445, struct.pack(">II", 1504, 43))
                if a != 1505 or change != "missing":
                    streams[a] = data
            with patch.object(e, "owner_stream", side_effect=lambda _, actor: streams.get(actor)):
                e.expired_team_sprint(None, 1504, 4.5 if change == "early" else 6.)
            for a in team:
                self.assertEqual(e.sprint_distance(a, 1., 6.), 0. if change else 9., change)

    def test_expired_war_treads_only_credits_named_heroes_between_lane_grants(self):
        # 8454884c #94356..64. The other ally can witness without receiving.
        for change in ("", "missing", "cancel", "witness", "duration", "target", "handle", "source"):
            e, _ = self.evidence(244, [])
            e.viewer, e.viewer_team = 1500, 1
            team = (1502, 1504, 1505)
            e.sides.update(dict.fromkeys(team, 2))
            e.equipment[1502][2006] = 497
            e.lost_sight.update(dict.fromkeys(team, 1.))
            streams = {}
            for a in team:
                data = frame(0., wire.OP_MATCH_SETTINGS, wire.MATCH_VIEWER.pack(a, wire.ARAL_MODE, 2))
                data += frame(2., 0x44c, struct.pack(">III8xH", 1502, 2006, 0xffffffff, 0x200))
                data += frame(2., 0x43e, self.grant(1502, 1502, 61, 2.2, 41))
                for handle, dest in enumerate((2001, 2002, 1502, 1504, 2003), 42):
                    if dest == 1504:
                        if change == "target":
                            dest = 1505
                        if change == "handle":
                            handle = 44
                        if change == "witness" and a == 1505:
                            handle += 10
                    data += frame(2., 0x43e, self.grant(
                        dest, 1505 if change == "source" else 1502, 282, 2. if change == "duration" else 3., handle))
                if change == "cancel":
                    data += frame(3., 0x445, struct.pack(">II", 1504, 45))
                if a != 1505 or change != "missing":
                    streams[a] = data
            with patch.object(e, "owner_stream", side_effect=lambda _, actor: streams.get(actor)):
                e.expired_team_sprint(None, 1504, 6.)
            for a in team:
                self.assertEqual(e.sprint_distance(a, 1., 6.), 0. if change or a == 1505 else 9., change)

    def test_hidden_uppercut_requires_victim_wire_and_measured_knockaway(self):
        # Ability__Tony__C, KNOCKAWAY_DISTANCE and KNOCKAWAY_STUN_DURATION.
        for change in ("", "viewer", "missing", "caster", "indicator", "warning", "damage",
                       "time", "stun", "rate", "distance", "origin", "landing", "cancel"):
            e, _ = self.evidence(244, [])
            e.templates.update({1505: 397 + (change == "caster"), 1504: 396})
            e.sides[1504], e.viewer_team = 1, 2
            e.hidden.add(1504)
            e.lost_sight[1504] = 1.
            e.children[40009] = (1505, 398 + (change == "indicator"), 1.)
            hit = self.hit(1504, 1505, -330., 5, 0)
            rows = [(0, 1., 0x43e, self.grant(40009, 1505, 867, .7 if change == "warning" else .8)),
                    (0, 1., 0x41e, hit),
                    (1, 1.5, 0x42e, struct.pack(">Iff", 1504, 9. + 2*(change == "landing"), 0.)),
                    (1, 1.5, 0x42b, struct.pack(">I4B", 1504, 2, 1, 1, 0))]
            t = 1.05 if change == "time" else 1.
            data = frame(0., wire.OP_MATCH_SETTINGS, wire.MATCH_VIEWER.pack(1504 + (change == "viewer"),
                                                                            wire.ARAL_MODE, 1))
            anchor = frame(t, 0x42e, struct.pack(">Iff", 1504, 1., 0.))
            data += frame(t, 0x43e, self.grant(1504, 1505, 22, .4 if change == "stun" else .2998)) + anchor
            if change != "cancel":
                data += frame(t, 0x43c, struct.pack(">II", 1504, 0))
            data += frame(t, 0x403, struct.pack(">IffffB", 1504, 32. + (change == "rate"),
                                                9. + (change == "distance"), 0., 0., 1)) + anchor
            data += frame(t, 0x41e, self.hit(1504, 1505, -331., 5, 0) if change == "damage" else hit)
            with patch.object(e, "owner_stream", return_value=None if change == "missing" else data):
                ok = e.hidden_uppercut(None, rows, 2, 1504, .75, (-float(change == "origin"), 0.),
                                       lambda lo, hi: 4*(hi-lo))
            self.assertEqual(bool(ok), not change, change)

    def test_recovery_after_charge_needs_the_midflight_stun_and_return_route(self):
        for change in ("", "stun", "duration", "missing", "axis", "start", "time", "stop"):
            at = self.at_tick
            e, rows = self.evidence(268, [
                (1., 0x43e, self.grant(1500, 1500, 693, .2)),
                (1., 0x403, struct.pack(">IffffB", 1500, 50., 10., 0., 0., 0)),
                (1., 0x42e, struct.pack(">Iff", 1500, 0., 0.)),
                (at(21), 0x43e, self.grant(1500, 1501, 23 if change == "stun" else 22,
                                           .25 if change == "duration" else .5)),
                (at(21), 0x42e, struct.pack(">Iff", 1500, 2.5, 0.)),
                (at(31 + (change == "time")), 0x42e, struct.pack(">Iff", 1500, 9.6, float(change == "axis"))),
            ])
            rows.append((0, at(33), 0x3fb, struct.pack(">IfffB", 1500, 9.2, 0., float(change == "stop"), 0)))
            if change == "missing":
                rows[4] = (0, at(21), 0xffff, b"")
            self.assertEqual(e.charge_recovery(rows, 6, 1500, at(21), (2.5 + (change == "start"), 0.)),
                             not change, change)

    def test_pursuit_counts_the_first_step_only_on_a_verified_two_leg_walk(self):
        e, _ = self.evidence(244, [])
        start = (1., 0., 0., "042E", 4.)
        for change in ("", "goal", "turn", "speed", "start", "extra"):
            end = (1.5, wire.binary32(1.79), wire.binary32(.2), "042E", 5. if change == "speed" else 4.)
            orders = [(self.at_tick(21 + (change == "start")), 0x3f9, 1.79 + (change == "turn"), 0.),
                      (1.5, 0x3f9, 1.79 + (change == "goal"), 4.)]
            if change == "extra":
                orders.insert(1, (1.3, 0x3f8, 2., 1.))
            self.assertEqual(e.waypoint_turn(orders, start, end, 0.), not change, change)

    def test_alpha_charge_needs_the_timed_grant_and_measured_midpoint(self):
        # ff8a37e1 #10507..09. The mode-zero charge lasts four ticks.
        def check(*, template=268, source=1500, definition=693, duration=.2, speed=50.,
                  anchor=1500, mode=0, prior=5., end=10., tick=22):
            e, _ = self.evidence(template, [
                (1., 0x43e, self.grant(1500, source, definition, duration)),
                (1., 0x403, struct.pack(">IffffB", 1500, speed, 10., 0., 0., mode)),
                (1., 0x42e, struct.pack(">Iff", anchor, 0., 0.)),
            ])
            return e.landing(1500, self.at_tick(tick), 1.5, end, 0., end-prior, (prior, 0.))

        self.assertTrue(check())
        for change in (dict(template=440), dict(source=1501), dict(definition=692), dict(duration=.25),
                       dict(speed=49.), dict(anchor=1501), dict(mode=1), dict(prior=4.9),
                       dict(end=10.1), dict(tick=21), dict(tick=24)):
            self.assertFalse(check(**change), change)

    def test_kick_route_needs_paired_anchors_lock_and_own_interruption(self):
        # b98d3255 #27476..80. The new route has a separate lock.
        def check(*, template=440, speed=30., anchor=0., lock=.1, source=1500,
                  interrupt=1501, definition=19, instance=43):
            e, rows = self.evidence(template, [
                (1., 0x403, struct.pack(">IffffB", 1501, speed, 3., 0., 0., 1)),
                (1., 0x42e, struct.pack(">Iff", 1501, 0., 0.)),
                (1., 0x402, struct.pack(">IffI", 1501, 10., 1., 1)),
                (1., 0x42e, struct.pack(">Iff", 1501, anchor, 0.)),
                (1., 0x43e, self.grant(1501, source, 34, lock)),
                (1., 0x43e, self.grant(1501, interrupt, definition, .5, instance)),
            ])
            return e.kick_replaces_dash(rows, 6)

        self.assertTrue(check())
        for change in (dict(template=268), dict(speed=29.), dict(anchor=.1), dict(lock=.2),
                       dict(source=1501), dict(interrupt=1500), dict(definition=20), dict(instance=42)):
            self.assertFalse(check(**change), change)

    def test_bounce_landing_requires_an_exact_in_flight_position(self):
        anchor = (1., 0x042E, struct.pack(">Iff", 1500, 0., 0.))
        e, _ = self.evidence(273, [
            (1., 0x0403, struct.pack(">IffffB", 1500, 20., 9., 0., 0., 1)), anchor,
            (1., 0x0402, struct.pack(">IffI", 1500, 10., 4.5, 1)), anchor,
        ])
        for end, prior, ok in [(1.5, (5., 0.), True), (1.5, (4., 0.), False),
                               (1.5, (5., .1), False), (1.25, (5., 0.), False)]:
            self.assertEqual(e.landing(1500, 1.25, end, 9., 0., 4., prior), ok)

    def test_delayed_control_owns_only_its_exact_third_origin(self):
        anchor = (2., 0x042E, struct.pack(">Iff", 2001, 1., 2.))
        for source, hold, x, expected in [(1500, .5, 1., True), (1501, .5, 1., False),
                                         (1500, .6, 1., False), (1500, .5, 1.1, False)]:
            e, r = self.evidence(440, [
                (2., 0x0403, struct.pack(">IffffB", 2001, 30., 4., 0., 2., 1)), anchor,
                (2., 0x0402, struct.pack(">IffI", 2001, 10., 1., 1)), anchor,
                (2., 0x043E, self.grant(2001, 1500, 34, .1)),
                (2., 0x043F, self.grant(2001, source, 23, .1, 43) + struct.pack(">Hf12x", 1, hold)),
                (2., 0x042E, struct.pack(">Iff", 2001, x, 2.)),
            ])
            self.assertEqual(e.delayed_origin(r, 7), expected)

    def test_only_independent_minion_actions_share_a_fix(self):
        anchor = (2., 0x042E, struct.pack(">Iff", 2001, 1., 2.))
        slide = (2., 0x0403, struct.pack(">IffffB", 2001, 15., 6., 0., 2., 1))
        bounce = (2., 0x0402, struct.pack(">IffI", 2001, 10., 1., 1))
        stun = (2., 0x043E, self.grant(2001, 1500, 22, .5))
        attack = (2., 0x0415, struct.pack(">IIB", 2001, 1500, 1))
        tether = (2., 0x043E, self.grant(2001, 1500, 1055, .1))
        for first, second, allowed in [(slide, bounce, True), (stun, slide, True),
                                       (slide, stun, True), (attack, tether, True),
                                       (slide, slide, False), (stun, bounce, False),
                                       (attack, stun, False)]:
            for x in (1., 1.1):
                last = (2., 0x042E, struct.pack(">Iff", 2001, x, 2.))
                e, r = self.evidence(436, [first, anchor, second, last])
                self.assertFalse(e.paired_minion(r, 2))
                self.assertEqual(e.paired_minion(r, 4), allowed and x == 1.)
        e, r = self.evidence(436, [stun, anchor, slide, anchor, bounce, anchor])
        self.assertFalse(e.paired_minion(r, 2))
        self.assertTrue(e.paired_minion(r, 4))
        self.assertFalse(e.paired_minion(r, 6))

    def test_weapon_components_are_per_victim_and_require_the_play(self):
        lance = [(1., 0x0416, struct.pack(">IfffB", 1500, 1., 0., 2., 1)),
                 (1.15, 0x043E, self.grant(1500, 1500, 741, 2.))]
        ylva = [(1.15, 0x0415, struct.pack(">IIB", 1500, 0xffffffff, 4)),
                (1.15, 0x03F2, self.spawn(438, 1500)),
                (1.15, 0x043E, self.grant(4000, 1500, 1051, -1.)),
                (1.15, 0x043E, self.grant(4000, 1500, 1052, 2., 43))]
        hit = self.hit(1501, 1500, -90., 10, 0)
        for template, rows in [(275, lance), (436, ylva)]:
            for source, events, valid in [(template, rows, True), (template, rows[1:], False),
                                          (245, rows, False), (template, rows[:-1], False)]:
                e, _ = self.evidence(source, events)
                self.assertFalse(e.weapon_hit(0, 1.2, 1500, 1501, hit))
                self.assertFalse(e.weapon_hit(0, 1.15, 1500, 1501, self.hit(1501, 1500, -90.)))
                self.assertEqual(e.weapon_hit(0, 1.15, 1500, 1501, hit), valid)
                self.assertFalse(e.weapon_hit(0, 1.15, 1500, 1501, hit))

    def test_lingering_damage_requires_a_live_predeath_owned_child(self):
        for template, child, definition, duration, word in [
            (269, 272, 711, 2.5, 10), (436, 438, 1056, .1, 0x040A),
        ]:
            for owner, born, destroy, marker, accepted in [
                (1500, 1., False, definition, True), (1501, 1., False, definition, False),
                (1500, 3., False, definition, False), (1500, 1., True, definition, False),
                (1500, 1., False, 61, False),
            ]:
                rows = [(born, 0x03F2, self.spawn(child, owner))]
                if destroy:
                    rows.append((4., 0x040B, struct.pack(">I", 4000)))
                rows += [(7., 0x043E, self.grant(1501, 1500, marker, duration)),
                         (7., 0x041E, self.hit(1501, 1500, -60., word))]
                e, r = self.evidence(template, rows)
                self.assertEqual(e.marked_hit(r, len(r)-1, 2.), accepted)

    def test_microheal_pairs_preserve_isolated_flood_detection(self):
        for amount, expected in [(.55, True), (.825, True), (.56, False)]:
            e, r = self.evidence(439, [(1., 0x041E, self.hit(1501, 1500, -5.5)),
                                       (1., 0x041E, self.hit(1500, 0xffffffff, amount, 5, 0))])
            self.assertEqual(e.paired_heal(r, 2), expected)
        for key, value, expected in [(0x589C2E36, .5, True), (0, .5, False),
                                     (0x589C2E36, .4, False)]:
            rows = [(1., 0x0428, struct.pack(">IIfB", 1500, key, 12., 1)),
                    (1., 0x041E, self.hit(1501, 1500, value, 5, 0)),
                    (1., 0x041E, self.hit(1500, 1500, .5, 5, 0)),
                    (1., 0x043E, self.grant(1501, 1500, 713, 2.)), (60., 0xffff, b"")]
            result = self.audit(269, rows)
            self.assertEqual(result["checks"]["impact_041e_no_microheal_flood"]["pass"], expected)

    def test_rally_integrates_only_the_latest_active_pulse(self):
        for template, df, seconds, distance in [(440, 1164, 7., 8.75), (440, 1165, 7., 0.),
                                                 (439, 1164, 7., 0.), (440, 1164, 20., 0.)]:
            rows = [(t, 0x043E, self.grant(1501, 1500, df, seconds)) for t in (1., 1.2)]
            e, _ = self.evidence(template, rows)
            self.assertAlmostEqual(e.action_distance(1501, 1.2, 30.), distance)
            self.assertEqual(e.action_distance(1501, 0., 1.), 0.)
            self.assertEqual(e.action_distance(1500, 1.2, 30.), 0.)

    def test_red_mist_tail_needs_cancel_cooldown_and_exact_instance(self):
        for cancel, key, duration, ok in [(41, 0xF3AD2EDC, 1., True), (40, 0xF3AD2EDC, 1., False),
                                          (41, 0, 1., False), (41, 0xF3AD2EDC, 2., False)]:
            e, _ = self.evidence(260, [
                (1., 0x043E, self.grant(1500, 1500, 579, -1., 41)),
                (1., 0x043E, self.grant(1500, 1500, 580, -1.)),
                (3., 0x0445, struct.pack(">II", 1500, cancel)),
                (3., 0x0428, struct.pack(">IIfB", 1500, key, 12., 1)),
                (3., 0x0441, struct.pack(">IIf", 1500, 42, duration)),
            ])
            self.assertEqual(5 in e.tails, ok)

    def test_retail_hit_renews_a_timed_self_grant(self):
        # ff8a37e1 #5709, #5812..5815, including original record padding.
        rows = [
            (87.706, 0x043E, bytes.fromhex("000005dd000005dd48000000127b02b1000000000000")),
            (88.312, 0x041E, bytes.fromhex("000005e1000005ddc2a2363800050000000000000000")),
            (88.312, 0x0428, bytes.fromhex("000005ddb4dc2957bf8000000000")),
            (88.312, 0x041E, bytes.fromhex("000005dd000005dd412a666600050000000000000000")),
            (88.312, 0x0441, bytes.fromhex("000005dd0000127b410000000000")),
        ]
        e, _ = self.evidence(268, rows)
        self.assertEqual(e.refreshes[689], 1)
        for missing in (0, 1, 3):
            e, _ = self.evidence(268, rows[:missing] + rows[missing+1:])
            self.assertFalse(e.refreshes)

    def test_sound_barrier_countdown_requires_an_unspent_timed_award(self):
        for change in ("", "hero", "timer", "grant", "late", "impact", "credit", "school"):
            t = 5.5 if change == "late" else 2.
            timer = struct.pack(">IIf", 1500, 43 if change == "grant" else 42,
                                2.95 if change == "timer" else 3.)
            e, _ = self.evidence(244 if change == "hero" else 258, [
                (1., 0x43e, self.grant(1500, 1500, 347, 4.)),
                (t, 0x41e, self.hit(1501, 1502 if change == "impact" else 1500, -34., 5, int(change == "school"))),
                (t, 0x41e, self.hit(1501, 1500, -15., 1, 1)),
                (t, 0x41d, struct.pack(">If4B", 1500, 100., 5 if change == "credit" else 4, 0, 1, 0)),
                (t+1, 0x441, timer), (t+1, 0x441, timer),
            ])
            self.assertEqual(e.refreshes[347], int(not change), change)

    def test_earned_duration_requires_a_live_instance_and_new_award(self):
        for df, duration, cause in [
            (347, 4., (0x041D, struct.pack(">IfBBBx", 1500, 10., 4, 0, 1))),
            (21, 2., (0x041E, self.hit(1501, 1500, -60.))),
        ]:
            for ts, owner, earned, ok in [(2., 1500, True, True), (1., 1500, True, False),
                                          (6., 1500, True, False), (2., 1501, True, False),
                                          (2., 1500, False, False)]:
                change = (ts, 0x0441, struct.pack(">IIf", 1500, 42, duration))
                e, _ = self.evidence(258, [
                    (1., 0x043E, self.grant(1500, owner, df, duration)),
                    (ts, 0x041E, self.hit(1501, 1500, -40.)),
                    (ts, *cause) if earned else (ts, 0xffff, b""),
                    change, change,
                ])
                self.assertEqual(e.refreshes[df], int(ok))

    def test_vox_resonance_needs_the_live_wave_and_exact_target(self):
        for owner, target, definition, ok in [(1500, 1501, 545, True), (1501, 1501, 545, False),
                                               (1500, 1500, 545, False), (1500, 1501, 546, False)]:
            e, r = self.evidence(258, [
                (1., 0x0416, struct.pack(">IfffB", 1500, 10., 0., 1., 2)),
                (1.1, 0x03F2, self.spawn(343, owner)),
                (1.1, 0x043F, self.grant(4000, 1500, 547, -1.) + struct.pack(">H16x", 1)),
                (1.3, 0x043E, self.grant(target, 1500, definition, 3.)),
                (1.3, 0x041E, self.hit(1501, 1500, -100.)),
            ])
            e.marked_hit(r, 5, None)
            self.assertEqual((1500, 1501, 1.3) in e.resonance, ok)

    def test_barrier_award_after_countdown_still_needs_live_original_and_damage(self):
        for duration, delta, origin, expected in [(4., 2., 1500, 1), (3., 2., 1500, 0),
                                                  (4., 1., 1500, 0), (4., 2., 1501, 0)]:
            e, _ = self.evidence(258, [
                (1., 0x043E, self.grant(1500, 1500, 347, duration)),
                (2., 0x0441, struct.pack(">IIf", 1500, 42, delta)),
                (3., 0x041E, self.hit(1501, origin, -60.)),
                (3., 0x041D, struct.pack(">IfBBBx", 1500, 10., 4, 0, 1)),
                (3., 0x0441, struct.pack(">IIf", 1500, 42, 4.)),
            ])
            self.assertEqual(e.refreshes[347], expected)

    def test_ion_cannon_requires_its_warning_clock_and_blast_geometry(self):
        for start, owner, instance, x, expected in [(1., 1500, 42, 2., True),
                (1.5, 1500, 42, 2., False), (1., 1501, 42, 2., False),
                (1., 1500, 41, 2., False), (1., 1500, 42, 6., False)]:
            close = struct.unpack(">f", struct.pack(">f", start + 1.3))[0]
            e, r = self.evidence(261, [
                (start, 0x0416, struct.pack(">IfffB", 1500, 0., 0., 0., 3)),
                (start, 0x03F2, self.spawn(264, owner)),
                (start, 0x043E, self.grant(4000, 1500, 594, 1.3)),
                (close, 0x0445, struct.pack(">II", 4000, instance)),
                (close, 0x040B, struct.pack(">I", 4000)),
                (4., 0x041E, self.hit(1501, 1500, -400.)),
            ])
            e.spell_contact(r, 6, (x, 0.))
            self.assertEqual(bool(e.ion_hits), expected)

    def test_glimmer_primary_stack_and_leech_match_the_detonating_arrow(self):
        from verify_wire_contract import AralEvidence
        for pid, source, distance, payment, expected in [
            (3000, 42, 2.05, 10., True), (3001, 42, 2.05, 10., False),
            (3000, 43, 2.05, 10., False), (3000, 42, 2.21, 10., False),
            (3000, 42, 2.05, 12., False),
        ]:
            t = self.at_tick(21)
            rows = [self.scene, (0, t, 0x41e, self.hit(1501, 1500, -200., 5, 0)),
                    (0, t, 0x443, struct.pack(">III", 1500, 42, 14)),
                    (0, t, 0x41c, struct.pack(">IIf4B", 1500, source, 5., 4, 1, 0, 0)),
                    (0, t, 0x41e, self.hit(1500, 0xffffffff, 20., 5, 0)),
                    (0, t, 0x41e, self.hit(1501, 1500, -100.)),
                    (0, t, 0x41e, self.hit(1500, 0xffffffff, payment, 5, 0)),
                    (0, t, 0x410, struct.pack(">I3fB", pid, distance, .5, 0., 1))]
            e = AralEvidence(rows, {1500: 267, 1501: 245})
            e.arrows[3000] = 1500, 1., 0., 0., 1., 0.
            e.short_shot(rows, 7)
            self.assertEqual(bool(e.arrow_hits), expected)

    def test_light_ribbon_requires_lane_contacts_root_and_position(self):
        from verify_wire_contract import AralEvidence
        for second, root, position, expected in [
            (-110., 36, 1., True), (-100., 36, 1., False),
            (-110., 35, 1., False), (-110., 36, 2., False),
        ]:
            rows = [self.scene, (0, 1., 0x416, struct.pack(">I3fB", 1500, 1., 0., 0., 1)),
                    (0, 1.25, 0x41e, self.hit(2001, 1500, -110.)),
                    (0, self.at_tick(26), 0x41e, self.hit(2002, 1500, second)),
                    (0, self.at_tick(26), 0x42e, struct.pack(">Iff", 1501, position, 0.)),
                    (0, self.at_tick(27), 0x43e, self.grant(1501, 1500, root, 1.5)),
                    (0, self.at_tick(27), 0x41e, self.hit(1501, 1500, -111.))]
            e = AralEvidence(rows, {1500: 281, 1501: 245, 2001: 289, 2002: 288})
            for i in range(len(rows)):
                e.observe(rows, i)
            self.assertEqual(bool(e.ribbon_hits), expected)

    def test_bulwark_stops_dead_reckoning_before_the_blocked_step(self):
        for source, duration, expected in [(1500, .5, 0.), (1501, .5, 1.), (1500, 1., 1.)]:
            result = self.audit(268, [
                (1., 0x403, struct.pack(">I4fB", 1500, 16., 4., 0., 0., 1)),
                (1.05, 0x43e, self.grant(1500, source, 19, duration)),
                (1.25, 0x42e, struct.pack(">Iff", 1500, 0., 0.)),
                (60., 0x42e, struct.pack(">Iff", 1500, 0., 0.))])
            self.assertAlmostEqual(result["metrics"]["movement"]["hero_042e_err1_max_per_min"], expected)

    def test_aral_walk_counts_the_first_published_step_and_still_rejects_excess(self):
        for dist, valid in [(4.39, True), (4.41, False)]:
            rows = [(40., 0x42e, struct.pack(">Iff", 1500, 0., 0.)),
                    (40.1, 0x3f8, struct.pack(">Bff", 16, 10., 0.)),
                    (41.05, 0x42e, struct.pack(">Iff", 1500, dist, 0.))]
            result = self.audit(432, [(39., 0x41c, struct.pack(">IIf4B", 1500, 0xffffffff, 4., 18, 1, 0, 0))
                                      ] + rows)
            self.assertEqual(result["checks"]["walk_speed_excess_lt_10pct"]["pass"], valid)

    def test_glimmer_splash_requires_primary_pair_leech_geometry_and_detonation(self):
        from verify_wire_contract import AralEvidence
        t = struct.unpack(">f", struct.pack(">f", 1.05))[0]
        for pid, word, heal, pos, expected in [
            (3000, 5, 15., (3., .5), True), (3001, 5, 15., (3., .5), False),
            (3000, 10, 15., (3., .5), False), (3000, 5, 10., (3., .5), False),
            (3000, 5, 15., (3., 1.1), False), (3000, 5, 15., (4.1, 0.), False),
        ]:
            rows = [self.scene]
            for target, code, kind in [(2001, word, 0), (2001, 10, 1), (1501, 10, 1)]:
                rows.append((0, t, 0x041E, self.hit(target, 1500, -100., code, kind)))
                rows.append((0, t, 0x041E, self.hit(1500, 0xffffffff, heal, 5, 0)))
            rows.append((0, t, 0x0410, struct.pack(">I3fB", pid, 1., .5, 0., 1)))
            e = AralEvidence(rows, {1500: 267, 1501: 245, 2001: 287})
            e.arrows[3000] = 1500, 1., 0., 0., 1., 0.
            e.spell_contact(rows, 5, pos)
            e.short_shot(rows, 7)
            self.assertEqual(bool(e.arrow_hits), expected)

    def test_short_directional_pair_requires_an_earlier_matching_arrow(self):
        for start, pid, word, expected in [(1., 3000, 5, True), (1.05, 3000, 5, False),
                                           (1., 3001, 5, False), (1., 3000, 1, False)]:
            rows = [
                (start, 0x0416, struct.pack(">IfffB", 1500, 8., 0., 0., 0)),
                (start, 0x040F, struct.pack(">II8fHBB", 3000, 0x3E3270A0, 0., 0., 0., 1., 0.,
                                           1., 0., 0., 52, 16, 16)),
                (1.05, 0x0415, struct.pack(">IIB", 1500, 1501, 8)),
                (1.05, 0x040D, struct.pack(">I8xH3B5x", 3300, 50, 16, 16, 17)),
                (1.05, 0x041E, self.hit(1501, 1500, -130., word, 0)),
                (1.05, 0x041E, self.hit(1501, 1500, -90.)),
                (1.05, 0x0410, struct.pack(">I3fB", pid, 1.3, .5, .1, 1)),
                (1.35, 0x041E, self.hit(1501, 1500, -70., 5, 0)),
            ]
            result = self.audit(267, rows)
            self.assertEqual(result["checks"]["no_premature_0ms_ranged_bonus"]["pass"], expected)



class TimeoutCallbackTests(unittest.TestCase):
    def test_baptiste_empowered_expiration_matches_instance(self):
        # Original ARAL 06 records 6419 and 6929, 3.93 seconds apart.
        applied = bytes.fromhex("000005dc000005dc44000000142403a8000000000000")
        expired = bytes.fromhex("000005dc00001424000000000000")
        with TemporaryDirectory() as temp:
            path = Path(temp) / "timeout.vgr"
            for body, accepted in ((expired, True), (struct.pack(">II6x", 1500, 0x1425), False)):
                with self.subTest(accepted=accepted):
                    path.write_bytes(frame(0, 0x043E, applied) + frame(3.93, 0x0446, body))
                    check = verify_replay(path)["checks"]["buff_0446_never_sent"]
                    self.assertEqual(check["pass"], accepted)


class JouleBeamTests(unittest.TestCase):
    def test_aral_paid_release_needs_the_next_step_reveal_and_facing_beam(self):
        # 1102a102. The release, debit and first beam pulse are distinct
        # from the ordinary 12-tick cast-start timeline.
        for change in ("", "mode", "cost", "selector", "late", "reveal", "heading", "pulse"):
            play = 98.75
            start = play + (.1 if change == "late" else .05)
            data = b"" if change == "mode" else frame(*AralWireTests.scene[1:])
            data += frame(0, 0x3f3, hero(440, 1500, 1, 16))
            data += frame(0, 0x3f3, hero(253, 1501, 2, 17))
            data += frame(play, 0x41d, struct.pack(">IfBBB3x", 1501, -99. if change == "cost" else -100., 2, 0, 1))
            data += frame(play, 0x416, struct.pack(">I3fB", 1501, 10., 0., 3., 2 + (change == "selector")))
            data += frame(start, 0x43e, AralWireTests.grant(1501, 1501 + (change == "reveal"), 61, 2.2))
            data += frame(start, 0x419, struct.pack(">II4f", 0x3851ef78, 1501, 1., .5, 3., float(change == "heading")))
            for offset in (0, 3, 6, 10 + (change == "pulse")):
                data += frame(start + offset / 20, 0x41e, AralWireTests.hit(1500, 1501, -75.3))
            result = replay_chunks(data)["metrics"]["combat"]
            self.assertEqual(result["joule_confirmed_player_hits"],
                             3 if change == "pulse" else 0 if change else 4, change)

    @staticmethod
    def audit(*, actor=253, selector=2, pfx=0x3851EF78, angle=0., stop=None,
              last=26, word=10, same_tick=False):
        frames = [
            frame(29, 0x03F3, hero(440, 1500, 1, 14)),
            frame(29, 0x03F3, hero(actor, 1501, 2, 17)),
            frame(30, 0x0416, struct.pack(">I3fB", 1501, 10, 0, 3, selector)),
            frame(30.6, 0x0419, struct.pack(">II4f", pfx, 1501, 1, 0.5, 3, angle)),
        ]
        for tick in (0, 3, 6, 10, 13, 16, 20, 23, last):
            if tick == last and stop:
                frames.append(frame(31.8, *stop))
            damage = frame((612 + tick) / 20, 0x041E,
                           struct.pack(">IIfHB7x", 1500, 1501, -95.19, word, 1))
            frames.append(damage)
            if tick == last and same_tick:
                frames.append(damage)
        with TemporaryDirectory() as temp:
            path = Path(temp) / "beam.vgr"
            path.write_bytes(b"".join(frames))
            return verify_replay(path)["metrics"]["combat"]

    def test_only_a_matching_live_beam_can_explain_sustained_crystal_hits(self):
        result = self.audit()
        self.assertEqual(result["joule_confirmed_player_hits"], 9)
        self.assertEqual(result["orphan_player_dmg_count"], 0)
        # Item cancellation (byte 9 = is_item = 1) must not cancel Joule's ability beam.
        self.assertEqual(
            self.audit(stop=(0x043C, struct.pack(">II2B", 1501, 2, 0, 1)))[
                "orphan_player_dmg_count"
            ],
            0,
        )
        for change in (
            dict(actor=255), dict(selector=1), dict(pfx=1), dict(angle=3.14), dict(word=5),
            dict(last=27), dict(last=30), dict(same_tick=True),
            dict(stop=(0x043C, struct.pack(">II2B", 1501, 2, 1, 0))),
            dict(stop=(0x0430, struct.pack(">II6x", 1501, 1500))),
        ):
            with self.subTest(change=change):
                self.assertGreater(self.audit(**change)["orphan_player_dmg_count"], 0)


class ChargeTests(unittest.TestCase):
    def test_high_rate_requires_every_viola_spend_and_a_timed_recharge(self):
        def check(*, template=924, cast=0, duplicate=False, replenish=3.0,
                  cooldown=0x16FA5609, initial=1, mode=1):
            data = frame(0, 0x03F3, hero(template, 1502, 1, 14))
            for start, slot, marker in ((0.1, 0, cooldown), (0.35, 1, 0x13FA5150)):
                data += frame(start, 0x0416, struct.pack(
                    ">I3fB", 1502, 6.0, 0.0, 2.0, slot if slot else cast
                ))
                data += frame(start, 0x0428, struct.pack(">IIIBx", 1502, marker, 0x3E99999A, 1))
                spend = frame(start, 0x0429, struct.pack(">IIIBx", 1502, slot, initial, mode))
                data += spend * (2 if duplicate else 1)
            for slot in range(2):
                data += frame(replenish + slot * 0.25, 0x0429,
                              struct.pack(">IIIBx", 1502, slot, 2, 1))
            with TemporaryDirectory() as tmp:
                path = Path(tmp) / "notes.vgr"
                path.write_bytes(data)
                return verify_replay(path)["checks"]["charges_0429_no_spam"]

        self.assertTrue(check()["verified_note_cycles"])
        for change in (dict(template=265), dict(cast=1), dict(duplicate=True),
                       dict(replenish=2.0), dict(cooldown=0x13FA5150),
                       dict(initial=0), dict(mode=0)):
            with self.subTest(**change):
                self.assertFalse(check(**change)["pass"])

    def test_repeated_sets_are_per_owner_and_slot_and_keep_the_rate_warning(self):
        data = frame(0, 0x03F3, hero(265, 1500, 1, 14))
        for tick, fields in enumerate(
            [
                (1500, 4, 1, 1),
                (1501, 4, 1, 1),
                (1500, 1, 1, 1),
                (1500, 4, 1, 1),
                (1500, 4, 2, 1),
                (1500, 4, 1, 1),
                (1500, 4, 1, 0),
                (1500, 4, 1, 1),
            ],
            1,
        ):
            data += frame(tick, 0x0429, struct.pack(">IIIBx", *fields))
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "charges.vgr"
            path.write_bytes(data)
            result = verify_replay(path)
        by_owner = result["metrics"]["combat"]["charges_0429_by_owner"]
        self.assertEqual([item["repeated"] for item in by_owner], [0, 1, 0])
        self.assertEqual(by_owner[1]["increases"], 1)
        self.assertEqual(by_owner[1]["decreases"], 1)
        self.assertFalse(result["checks"]["charges_0429_no_spam"]["pass"])


class AttackRevealCheckpointTests(unittest.TestCase):
    @staticmethod
    def effect(
        t,
        instance,
        *,
        actor=1515,
        source=None,
        definition=61,
        duration=0x4066,
        extended=False,
        padded=False,
    ):
        body = struct.pack(
            ">IIHIH",
            actor,
            actor if source is None else source,
            duration,
            instance,
            definition,
        )
        if extended:
            body += struct.pack(">H4I", 1, 0, 0, 0, 0)
        if padded:
            body += bytes(4 if extended else 6)
        return frame(t, 0x043F if extended else 0x043E, body)

    def audit(self, live, restored, *, after=b"", closed=True):
        first = frame(35, 0x03F3, hero(440, 1515, 1, 14)) + live
        second = frame(40, 0x046F, bytes(69)) + frame(
            40, 0x03F3, hero(440, 1515, 1, 14)
        )
        second += restored
        if closed:
            second += frame(40, 0x0470, b"\0")
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "0.vgr").write_bytes(first)
            (root / "1.vgr").write_bytes(second + after)
            return verify_replay(root)["checks"]["checkpoint_attack_reveals_unique"]

    def test_each_visibility_definition_has_one_instance_per_checkpoint(self):
        # c65272bb, actor 1515: 35.020..39.644s, both first IDs survive at 40.032s.
        for extended in (True, False):
            for definition, first, last in ((61, 8741, 8935), (66, 8768, 8936)):
                with self.subTest(extended=extended, definition=definition):
                    live = b"".join(
                        self.effect(t, i, definition=definition, padded=extended)
                        for t, i in ((35.76, first), (37.59, first + 80), (39.64, last))
                    )
                    restored = self.effect(
                        40,
                        first,
                        definition=definition,
                        duration=0x3F3F,
                        extended=extended,
                    )
                    final = self.effect(
                        40,
                        last,
                        definition=definition,
                        duration=0x3F3F,
                        extended=extended,
                    )
                    good = self.audit(live, restored, after=final)
                    self.assertTrue(good["pass"])
                    self.assertIn("0/1", good["value"])
                    for duplicate in (restored, final):
                        bad = self.audit(live, restored + duplicate)
                        self.assertFalse(bad["pass"])
                        self.assertIn("1/2", bad["value"])
                        self.assertIn("1515", bad["value"])
                    self.assertTrue(
                        self.audit(live, restored + final, closed=False)["pass"]
                    )

    def test_only_prior_compact_attack_reveals_establish_provenance(self):
        live = (
            self.effect(39, 1)
            + self.effect(39, 2, definition=66)
            + self.effect(39, 3, duration=0x4400)
            + self.effect(39, 4, definition=66, duration=0xBC00)
            + self.effect(39, 5, source=1516)
            + self.effect(39, 6, actor=1516)
            + self.effect(39, 7, extended=True)
        )
        restored = b"".join(
            self.effect(40, i, duration=0x3C00, extended=True, **fields)
            for i, fields in (
                (1, {}),
                (2, {"definition": 66}),
                (3, {}),
                (4, {"definition": 66}),
                (5, {"source": 1516}),
                (6, {"actor": 1516}),
                (7, {}),
                (8, {}),
            )
        )
        result = self.audit(live, restored)
        self.assertTrue(result["pass"])
        self.assertIn("0/3", result["value"])

    def test_cancelled_reassigned_or_modified_instances_are_not_evidence(self):
        previous = self.effect(39, 1) + self.effect(39, 2)
        restored = self.effect(40, 1, duration=0x3C00) + self.effect(
            40, 2, duration=0x3C00
        )
        for reset in (
            frame(39.5, 0x0445, struct.pack(">II6x", 1515, 2)),
            frame(39.5, 0x0446, struct.pack(">II6x", 1515, 2)),
            frame(39.5, 0x0441, struct.pack(">IIf", 1515, 2, 1.5)),
            self.effect(39.5, 2, duration=0x4400),
            self.effect(39.5, 2, definition=66),
        ):
            with self.subTest(reset=reset):
                check = self.audit(previous + reset, restored)
                self.assertTrue(check["pass"])
                self.assertIn("0/1", check["value"])


class CombatChildTests(unittest.TestCase):
    def gauntlet(self, *, owner=257, omit=None, mutate=None, delay=1.1, repeat=None, destroy=False):
        # ARAL 04 #22520..22709. Use tick labels for the local manifest.
        fixture = (Path(__file__).resolve().parents[1]
                   / "crates/game/src/modes/aral/fixtures/ardan_gauntlet.tsv")
        packets = {}
        for line in fixture.read_text(encoding="utf8").splitlines()[1:]:
            _, number, op, body = line.split("\t")
            packets[int(number)] = (int(op, 16), bytes.fromhex(body))
        first = frame(0, 0x03F3, hero(owner, 1500, 1, 14))
        first += frame(0, 0x03F3, hero(257, 1501, 1, 15))
        for number in (22520, 22521, 22708, 22709):
            if number == omit:
                continue
            op, body = packets[number]
            if mutate and mutate[0] == number:
                _, offset = mutate
                body = body[:offset] + bytes([body[offset] ^ 1]) + body[offset + 1:]
            first += frame(1 if number < 22708 else 1 + delay, op, body)
            if number == 22521 and repeat == "early":
                first += frame(1.7, *packets[22520]) + frame(1.7, *packets[22521])
        first += frame(9, 0x040B, struct.pack(">I2x", 0x1787))
        if destroy:
            first += frame(9, 0x040B, struct.pack(">I2x", 0x177D))
        end = frame(30, 0x0470, b"\0")
        if repeat == "late":
            end = frame(30, *packets[22520]) + end
        return replay_chunks(first, frame(10, 0x0470, b"\0"), frame(20, 0x0470, b"\0"), end)

    def test_warning_can_end_silently_only_on_witnessed_arena_formation(self):
        key = "combat_children_and_infinite_buffs_cleaned"
        for repeat in (None, "early"):
            replay = self.gauntlet(repeat=repeat)
            self.assertTrue(replay["checks"][key]["pass"])
            combat = replay["metrics"]["combat"]
            self.assertEqual(combat["gauntlet_warnings_formed"], 1)
            self.assertEqual(combat["combat_children_without_destroy"], 1)
        explicit = self.gauntlet(omit=22708, destroy=True)
        self.assertTrue(explicit["checks"][key]["pass"])
        self.assertEqual(explicit["metrics"]["combat"]["gauntlet_warnings_formed"], 0)
        for case in (
            dict(owner=273), dict(omit=22521), dict(omit=22708), dict(omit=22709),
            dict(delay=1.05), dict(delay=1.15), dict(mutate=(22521, 7)),
            dict(mutate=(22521, 15)), dict(mutate=(22708, 115)),
            dict(mutate=(22709, 8)), dict(mutate=(22709, 15)), dict(mutate=(22709, 21)),
        ):
            with self.subTest(case=case):
                replay = self.gauntlet(**case)
                self.assertFalse(replay["checks"][key]["pass"])
                self.assertEqual(replay["metrics"]["combat"]["gauntlet_warnings_formed"], 0)
        replay = self.gauntlet(repeat="late")
        self.assertFalse(replay["checks"][key]["pass"])
        self.assertEqual(replay["metrics"]["combat"]["gauntlet_warnings_restored_late"], 1)

    def test_skin_check_covers_the_full_child_catalog(self):
        import re
        from verify_wire_contract import COMBAT_CHILD_AND_PET_TEMPLATES

        source = (
            Path(__file__).resolve().parents[1] / "crates/data/src/ability_profiles.rs"
        )
        enum = (
            source.read_text(encoding="utf-8")
            .split("pub enum CombatChildTemplate {", 1)[1]
            .split("}", 1)[0]
        )
        ids = {int(raw) for raw in re.findall(r"(?m)^\s*\w+\s*=\s*(\d+),", enum)}
        neutral = (source.parent / "entity_template.rs").read_text(encoding="utf-8")
        ids.add(int(re.search(r"JungleMinionTreeEntRootField\s*=\s*(\d+),", neutral)[1]))
        self.assertEqual(COMBAT_CHILD_AND_PET_TEMPLATES, ids)
        data = frame(0, 0x03F3, hero(413, 1500, 1, 14))
        for i, template in enumerate(sorted(ids)):
            data += frame(
                1, 0x03F2, struct.pack(">III104xB5x", template, 0, 40000 + i, 200 + i)
            )
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "children.vgr"
            path.write_bytes(data)
            result = verify_replay(path)
        check = result["checks"]["combat_child_and_pet_skin_nonzero"]
        self.assertFalse(check["pass"])
        self.assertTrue(check["value"].startswith(f"{len(ids)}/{len(ids)} "))


class WarhawkTests(unittest.TestCase):
    def audit(
        self,
        *,
        contact=2210,
        slot=22,
        template=916,
        effect=201,
        x=7.0,
        target=1500,
        delay=0.5,
        second=-7.45,
    ):
        # A delayed impact is written before the detonation in the same tick.
        # Burns carry the target and source but no copy of the missile ID.
        def damage(t, victim, amount):
            return frame(
                t, 0x041E, struct.pack(">IIfHB7x", victim, 1505, amount, 10, 1)
            )

        data = (
            frame(29, 0x03F3, hero(439, 1500, 1, 17))
            + frame(29, 0x03F3, hero(template, 1505, 2, 22))
            + frame(
                30,
                0x040E,
                struct.pack(
                    ">II4fHBB", 2210, 0x11A1FF52, 7, 0, 3, 2.8, effect, slot, slot
                ),
            )
            + damage(30.8, target, -395.3)
            + frame(30.8, 0x0410, struct.pack(">I3fB", contact, x, 0.5, 3, 1))
            + damage(30.8 + delay, 1500, -7.45)
            + damage(31.8, 1500, second)
        )
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "barrage.vgr"
            path.write_bytes(data)
            return verify_replay(path)["metrics"]["combat"]

    def test_repeated_burn_matches_only_a_confirmed_player_impact(self):
        result = self.audit()
        self.assertEqual(result["warhawk_confirmed_player_hits"], 3)
        self.assertEqual(result["orphan_player_dmg_count"], 0)
        for changed in (
            dict(contact=2211),
            dict(slot=17),
            dict(template=265),
            dict(effect=110),
            dict(x=8),
            dict(target=1501),
        ):
            with self.subTest(changed=changed):
                result = self.audit(**changed)
                self.assertEqual(result["warhawk_confirmed_player_hits"], 0)
                self.assertGreater(result["orphan_player_dmg_count"], 0)
        for changed in (dict(delay=0.45), dict(second=-7.4)):
            result = self.audit(**changed)
            self.assertEqual(result["warhawk_confirmed_player_hits"], 1)
            self.assertGreater(result["orphan_player_dmg_count"], 0)

    def test_exact_nine_tick_projectile_flight_is_inside_visual_window(self):
        from verify_wire_contract import outside_channel_window

        fired = struct.unpack(">f", struct.pack(">f", 31.55))[0]
        self.assertGreater(32.0 - fired, 0.45)
        self.assertFalse(outside_channel_window(fired, 32.0))
        self.assertTrue(outside_channel_window(fired, 32.05))
        self.assertTrue(outside_channel_window(31.5499, 32.0))


class RiseActorTests(unittest.TestCase):
    @staticmethod
    def spawn(template, skin, actor, slot, at=250.0):
        body = bytearray(117)
        struct.pack_into(">III", body, 0, template, skin, actor)
        body[116] = slot
        return frame(at, 0x03F2, body)

    def scene(
        self, *, left_skin=0xC10B41DA, right=True, tail=b"", solo=True, local=False
    ):
        mode = b"*GameMode_5v5_SoloBots*" if solo else b"*GameMode_Blitz*"
        data = (
            frame(250.0, 0x046F, mode.ljust(69, b"\0"))
            + frame(250.0, 0x03F3, hero(397, 1506, 1, 17))
            + self.spawn(329, 0xB53588B5, 6531, 37)
            + self.spawn(329, 0xB53588B5, 6530, 36)
            + self.spawn(330, left_skin, 6532, 54)
            + (self.spawn(330, 0xC10B41DA, 6533, 57) if right else b"")
            + tail
        )
        with TemporaryDirectory() as temp:
            path = Path(temp) / "scene.vgr"
            path.write_bytes(data)
            if local:
                with patch(
                    "verify_wire_contract.resolve_vgr_files",
                    return_value=("manifest:5v5_bots_solo", [path]),
                ):
                    return verify_replay(path)["checks"].get("rise_scene_actors")
            return verify_replay(path)["checks"].get("rise_scene_actors")

    def test_local_recording_must_declare_each_neutral_at_first_spawn(self):
        wing = self.spawn(331, 0x4DD5B7D0, 10621, 88, at=540.0)
        claw = self.spawn(332, 0x4DD5B7D0, 12621, 89, at=900.0)
        later = self.spawn(332, 0x4DD5B7D0, 12621, 89, at=900.05)
        after = frame(901.0, 0x042E, struct.pack(">IffH", 1506, 34.47, 18.42, 0))
        self.assertTrue(self.scene(tail=wing + claw + after, local=True)["pass"])
        self.assertIn(
            "missing dragon 331", self.scene(tail=claw + after, local=True)["value"]
        )
        self.assertIn(
            "missing dragon 332", self.scene(tail=wing + later, local=True)["value"]
        )
        # A partial ending at the spawn tick or non-simulation timestamps
        # cannot prove that a scheduled declaration was skipped.
        self.assertTrue(self.scene(tail=wing, local=True)["pass"])
        self.assertTrue(self.scene(tail=after)["pass"])

    def test_both_keepers_must_be_restored_with_their_own_skin(self):
        self.assertTrue(self.scene()["pass"])
        self.assertIn("6532 template 330", self.scene(left_skin=0xB53588B5)["value"])
        self.assertIn("6533 missing shop", self.scene(right=False)["value"])
        self.assertIsNone(self.scene(left_skin=0xB53588B5, solo=False))

    def test_detect_id_reuse_and_moves_without_a_second_spawn(self):
        for packet, reason in (
            (self.spawn(333, 0xEB39CE55, 12487, 74), "12487 dragon 333"),
            (self.spawn(335, 0xEB39CE55, 6530, 63), "6530 template 335"),
            (frame(347.05, 0x03F8, struct.pack(">Bff", 57, 75, -5)), "6533 0x03f8"),
            (
                frame(306.6, 0x042E, struct.pack(">IffH", 6586, 34.47, 18.42, 0)),
                "6586 0x042E",
            ),
        ):
            with self.subTest(reason=reason):
                result = self.scene(tail=packet)
                self.assertFalse(result["pass"])
                self.assertIn(reason, result["value"])


def replay_chunks(*chunks, source="manifest:5v5_bots_solo"):
    with TemporaryDirectory() as temp:
        paths = []
        for index, data in enumerate(chunks):
            path = Path(temp) / f"{index}.vgr"
            path.write_bytes(data)
            paths.append(path)
        with patch(
            "verify_wire_contract.resolve_vgr_files", return_value=(source, paths)
        ):
            return verify_replay(Path(temp))


def checkpoint_metrics(first, second, source="manifest:5v5_bots_solo"):
    return replay_chunks(first, second, source=source)["metrics"]["movement"]


class NativeWalkClockTests(unittest.TestCase):
    def test_fold_spire_requires_a_single_anchored_cast_and_the_release_tick(self):
        from verify_wire_contract import spire_resume
        # Fold, 370.45. 8033dd36 #8050..63 has the same stop and release,
        # with the retail correction following the point play.
        sample = [
            (0, 1., 0x3fb, bytes.fromhex("000005e140b3e9bd3be7a8f840866d55000000000000")),
            (0, 1., 0x42e, bytes.fromhex("000005e140b3e9bd40866d55")),
            (0, 1., 0x416, bytes.fromhex("000005e1bf03386c3be7a8f840709cab00")),
            (0, 1.0499999523162842, 0x428, bytes.fromhex("000005e159e6b9c5402ccccd0100")),
            (0, 1.100000023841858, 0x3f9, bytes.fromhex("163e52a2e63be7a8f84073cbc401")),
        ]
        def valid(rows):
            return spire_resume(rows, len(rows)-1, 1505, 0)
        self.assertTrue(valid(sample))
        for j in range(len(sample)):
            self.assertFalse(valid(sample[:j] + sample[j+1:]))
        for j, byte in [(0, 3), (1, 7), (2, 16), (3, 3), (3, 6), (3, 12), (4, 13)]:
            rows = sample.copy()
            body = bytearray(rows[j][3])
            body[byte] ^= 1
            rows[j] = (*rows[j][:3], bytes(body))
            self.assertFalse(valid(rows), (j, byte))
        self.assertFalse(valid(sample[:-1] + sample[-2:]))
        self.assertFalse(valid(sample + sample[-1:]))
        self.assertFalse(valid(sample[:3] + [(0, sample[-1][1], *sample[3][2:]), sample[-1]]))

    # c65272bb #11705, #11843, #11857, #12291..12301 and #12587..12597.
    ROUTE = bytes.fromhex("1241035c29c263e1480000000000")
    STOP = bytes.fromhex("000005ee40745e3a3d75be29c2626698000000000000")
    GOLD = bytes.fromhex("000005ee3e99999a060000000000")
    XP = bytes.fromhex("000005ee3d75c290080001000000")
    TIMES = (50.042, 50.042, 50.13421, 50.22446, 50.45147, 50.45147,
             50.55335, 50.64839, 50.74569, 50.84336, 50.93708, 51.07748)

    def audit(self, *, template=413, slot=18, route=ROUTE, xp=XP, times=TIMES,
              stop=STOP, source="raw-vgr", solo=True, paid_before_stop=False):
        mode = b"*GameMode_5v5_SoloBots*" if solo else b"*GameMode_Blitz*"
        actor = bytearray(hero(template, 1518, 1, slot))
        struct.pack_into(">3f", actor, 18, -.820055, .059996, -56.5314)
        struct.pack_into(">f", actor, 74, 3.7)

        def scene(t):
            return frame(t, 0x046F, mode.ljust(70, b"\0")) + frame(t, 0x03F3, actor)

        first = scene(40.) + frame(40., 0x0470, b"\0") + frame(49.62668, 0x03F8, route)
        start, end = self.TIMES[0], self.TIMES[-1]
        second = scene(start) + frame(start, 0x03F8, self.ROUTE[:9])
        second += frame(start, 0x0470, b"\0")
        for t in times:
            if t == end and not paid_before_stop:
                second += frame(end, 0x03FB, stop)
            second += frame(t, 0x041D, self.GOLD) + frame(t, 0x041D, xp)
        if paid_before_stop:
            second += frame(end, 0x03FB, stop)
        return checkpoint_metrics(first, second, source=source)

    def test_batched_checkpoint_keeps_the_segment_and_the_ten_percent_limit(self):
        movement = self.audit()
        self.assertEqual(movement["walk_segments_evaluated"], 1)
        self.assertEqual(movement["walk_max_excess_pct"], 9.)
        self.assertEqual(movement["walk_segments_over_10pct_fast"], 0)
        for change in (
            dict(stop=self.STOP[:4] + struct.pack(">f", 3.95) + self.STOP[8:]),
            dict(template=265), dict(slot=19), dict(solo=False),
            dict(route=b"\x13" + self.ROUTE[1:]),
            dict(route=self.ROUTE[:-1] + b"\1"),
            dict(xp=b"\0\0\x05\xef" + self.XP[4:]),
            dict(xp=self.XP[:-1] + b"\1"), dict(paid_before_stop=True),
            dict(times=self.TIMES[1:]), dict(times=self.TIMES[:5] + self.TIMES[6:]),
            dict(times=self.TIMES[:5] + self.TIMES[4:]),
            dict(times=(self.TIMES[0], *self.TIMES)),
            dict(source="manifest:5v5_bots_solo"),
        ):
            with self.subTest(change=change):
                self.assertEqual(self.audit(**change)["walk_segments_over_10pct_fast"], 1)


class RiverBoostTests(unittest.TestCase):
    # c65272bb #3449, #3457, #8189, #8207 and #8410..11.
    CHECKER = bytes.fromhex("000005f2ffffffffbc000000198500ba000000000000")
    OWNER = bytes.fromhex("000005dcffffffffbc000000198d00ba000000000000")
    NORTH = bytes.fromhex(
        "000005f2ffffffff3800000021c200bc00013f80000000000000000000000000000000000000"
    )
    RENEW = bytes.fromhex(
        "000005f2ffffffff3800000021c900bc00013f80000000000000000000000000000000000000"
    )
    INCOMING = bytes.fromhex("000005f2ffffffff45000000222600bb000000000000")
    CANCEL = bytes.fromhex("000005f2000021c2000000000000")

    def test_only_the_first_handle_cancels_renewals_and_overlaps_count_once(self):
        r = RiverBoosts()
        r.apply(5., 0x043E, self.CHECKER)
        r.apply(5., 0x043E, self.OWNER)
        r.apply(31.75, 0x043F, self.NORTH)
        r.apply(32.05, 0x043F, self.RENEW)
        self.assertAlmostEqual(r.distance(1522, 31., 33., 47., 52.), 1.5 * .8)
        self.assertEqual(r.distance(1500, 31., 33., 47., 52.), 0.)
        self.assertEqual(r.distance(1522, 31., 33., -47., -52.), 0.)
        r.end(1522, 32.1, 8649)
        self.assertAlmostEqual(r.distance(1522, 32., 33., 47., 52.), 1.5 * .55)
        actor, instance = struct.unpack_from(">II", self.CANCEL)
        r.end(actor, 32.25, instance)
        self.assertAlmostEqual(r.distance(1522, 32., 33., 47., 52.), 1.5 * .25)
        r.apply(34.95, 0x043F, self.NORTH)
        r.apply(35., 0x043E, self.INCOMING)
        r.apply(35.1, 0x043F, self.RENEW)
        self.assertAlmostEqual(r.distance(1522, 34., 36., 47., 52.), 1.5 * .05)
        r.apply(40., 0x043F, self.RENEW)
        self.assertEqual(r.distance(1522, 40., 41., 47., 52.), .75)

    def test_only_continuous_outward_river_flow_separates_from_the_walk_cap(self):
        r = RiverBoosts()
        r.apply(5., 0x43e, self.CHECKER)
        r.apply(31.75, 0x43f, self.NORTH)
        r.apply(32.05, 0x43f, self.RENEW)
        self.assertEqual(r.outward_distance(1522, 32., 32.5, 47., 51.), .75)
        for z0, z1 in [(51., 47.), (-47., -51.), (-1., 1.), (1., 1.)]:
            self.assertEqual(r.outward_distance(1522, 32., 32.5, z0, z1), 0.)
        self.assertEqual(r.outward_distance(1522, 32., 32.6, 47., 51.), 0.)
        r.apply(32.25, 0x43e, self.INCOMING)
        self.assertEqual(r.outward_distance(1522, 32., 32.5, 47., 51.), 0.)

    def test_malformed_or_unregistered_pulses_never_raise_the_speed_bound(self):
        n = self.NORTH
        for offset, replacement in (
            (4, bytes(4)), (8, b"\x38\x01"), (8, bytes(2)), (10, bytes(4)),
            (16, b"\0\x02"), (18, bytes(4)), (22, b"\x01"), (37, b"\x01"),
        ):
            with self.subTest(offset=offset):
                r = RiverBoosts()
                r.apply(5., 0x043E, self.CHECKER)
                r.apply(32., 0x043F, n[:offset] + replacement + n[offset + len(replacement):])
                self.assertEqual(r.distance(1522, 32., 33., 47., 52.), 0.)
        r = RiverBoosts()
        r.apply(5., 0x043E, self.OWNER)
        r.apply(5., 0x043E, self.CHECKER[:10] + self.OWNER[10:])
        r.apply(32., 0x043F, n)
        r.apply(33., 0x043F, n[:-1])
        r.apply(34., 0x043E, n)
        self.assertEqual(r.distance(1522, 31., 35., 47., 52.), 0.)

    def test_movement_gate_still_detects_excess_during_a_real_boost_and_a_lock(self):
        def audit(distance, boost=True, lock=False, solo=True):
            mode = b"*GameMode_5v5_SoloBots*" if solo else b"*GameMode_Blitz*"
            actor = bytearray(hero(265, 1522, 1, 17))
            struct.pack_into(">3f", actor, 18, 0., 0., 48.)
            struct.pack_into(">f", actor, 74, 4.)
            data = frame(40., 0x046F, mode.ljust(69, b"\0")) + frame(40., 0x03F3, actor)
            data += frame(40., 0x043E, self.CHECKER)
            if lock:
                data += frame(40., 0x043E, self.INCOMING)
            if boost:
                data += frame(40., 0x043F, self.NORTH)
            data += frame(41., 0x042E, struct.pack(">IffH", 1522, 0., 48. + distance, 0))
            return replay_chunks(data)["checks"]["walk_speed_excess_lt_10pct"]["pass"]

        self.assertTrue(audit(4.75))
        self.assertFalse(audit(5.3))
        self.assertFalse(audit(4.75, boost=False))
        self.assertFalse(audit(4.75, lock=True))
        self.assertFalse(audit(4.75, solo=False))


class WeaponAbilityTests(unittest.TestCase):
    DRIFT = "hero_no_oscillation_or_large_042e_drift"
    # ARAL 01 #4359..4362, #4371 and ARAL 02 #6556..6559, #6566.
    DASH = (
        (0x043F, "000005e0000005e038cc00001196003400010000000000000000000000d50000000000000000"),
        (0x040D, "000011983e3270a00000000000d51414140000000000"),
        (0x0403, "000005e042340065c0221b343d192e1f40d78f110000"),
        (0x042E, "000005e040963be43fafcabf0000"),
        (0x041E, "000005df000005e0c18a7d7c000a0000000000000000"),
    )
    RETURN = (
        (0x043F, "000005dc000005dc380000001292003400010000000000000000000000d60000000000000000"),
        (0x040D, "000012943e3270a00000000000d61010100000000000"),
        (0x0403, "000005dc420555923fa9a92b3d192e1f4009aa680000"),
        (0x042E, "000005dcc0da580040fe516b0000"),
        (0x041E, "000005df000005dcc1cf4f73000a0000000000000000"),
    )
    # ARAL 00 #25338, #25553..25560, #25566. The leap's destination
    # differs from the orbit's final anchor on 042E and 0407.
    SWEEP = (
        (0x0406, "000005dc0000000000000000000005dd00000000c19b40c23d192e1f40801aa2000000000000"),
        (0x0416, "000005dcc15764f93ac26a00409a240f050000000000"),
        (0x042E, "000005dcc19b40c240801aa20000"),
        (0x043E, "000005dc000005dc406600001bab003d000000000000"),
        (0x043E, "000005dc000005dc3a6600001bac0332000000000000"),
        (0x0445, "000005dc00001b77000000000000"),
        (0x0428, "000005dc5db5e8d741ed00000100"),
        (0x0445, "000005dc00001b79000000000000"),
        (0x0407, "000005dcc19b40c23d192e1f40801aa2000000000000"),
        (0x041E, "0000182f000005dcc3160000000a0000000000000000"),
    )

    def verify(self, packets, *, template=None, slot=None, omit=None, mutate=None, delay=0.,
               interrupt=None, late_end=False, extra=b""):
        orbit = packets == self.SWEEP
        actor = 1504 if packets == self.DASH else 1500
        slot = slot if slot is not None else (20 if actor == 1504 else 16)
        data = frame(0, 0x03F3, hero(template or (273 if orbit else 925), actor, 1, slot))
        data += frame(0, 0x03F3, hero(257, 1501, 2, 17))
        data += frame(0, 0x03F3, hero(397, 1503, 2, 19))
        for index, (op, sample) in enumerate(packets):
            if orbit and op == 0x0416:
                data += frame(1.9, 0x042E, struct.pack(">Iff2x", actor, 0., 0.))
            if index == omit:
                continue
            body = bytearray.fromhex(sample)
            if mutate and index == mutate[0]:
                body[mutate[1]] ^= 1
            t = 1. if op == 0x0406 else 2.
            if op == 0x0407 and late_end:
                t += .05
            if op == 0x041E:
                if interrupt:
                    data += frame(2., interrupt, struct.pack(">I18x", actor))
                t += delay
            data += frame(t, op, body)
        return replay_chunks(data + extra)

    def test_amael_requires_the_tracked_self_projectile_and_motion_anchor(self):
        key = "impact_crystal_ty_official"
        for packets in (self.DASH, self.RETURN):
            for delay in (0., .3):
                replay = self.verify(packets, delay=delay)
                combat = replay["metrics"]["combat"]
                self.assertEqual(combat["impact_000a_ty0_pct"], 100.)
                self.assertEqual(combat["impact_000a_amael_dash"], 1)
                self.assertEqual(combat["impact_000a_unexplained_ty0"], 0)
                self.assertTrue(replay["checks"][key]["pass"])
        for case in (
            dict(template=273), dict(slot=21), dict(delay=.35), dict(interrupt=0x0430),
            dict(interrupt=0x0432), *[dict(omit=i) for i in range(4)],
            *[dict(mutate=(0, offset)) for offset in (7, 8, 15, 17, 29, 37)],
            *[dict(mutate=(1, offset)) for offset in (4, 13, 16, 21)],
            dict(mutate=(2, 20)), dict(mutate=(3, 3)), dict(mutate=(4, 7)),
        ):
            with self.subTest(case=case):
                replay = self.verify(self.DASH, **case)
                self.assertFalse(replay["checks"][key]["pass"])
                self.assertEqual(replay["metrics"]["combat"]["impact_000a_amael_dash"], 0)

    def test_sweep_requires_matching_attachment_release_and_correction(self):
        for delay in (0., .2):
            replay = self.verify(self.SWEEP, delay=delay)
            movement = replay["metrics"]["movement"]
            self.assertEqual(movement["corr_042e_idris_exits"], 1)
            self.assertEqual(movement["corr_042e_gt5u_jumps"], 0)
            self.assertIn("042e_err>1u_max=0.0/m", replay["checks"][self.DRIFT]["value"])
            self.assertEqual(replay["metrics"]["combat"]["impact_000a_idris_sweep"], 1)
        for case in (
            dict(template=925), dict(omit=0), dict(mutate=(0, 15)), dict(mutate=(1, 16)),
            dict(mutate=(3, 7)), dict(mutate=(4, 15)), dict(mutate=(6, 4)), dict(omit=7),
            dict(mutate=(8, 3)), dict(mutate=(8, 4)), dict(late_end=True, delay=.05),
        ):
            with self.subTest(case=case):
                replay = self.verify(self.SWEEP, **case)
                movement = replay["metrics"]["movement"]
                self.assertEqual(movement["corr_042e_idris_exits"], 0)
                self.assertEqual(movement["corr_042e_gt5u_jumps"], 1)
                self.assertNotIn("042e_err>1u_max=0.0/m", replay["checks"][self.DRIFT]["value"])
                self.assertEqual(replay["metrics"]["combat"]["impact_000a_idris_sweep"], 0)
        late = self.verify(self.SWEEP, delay=.25)
        self.assertEqual(late["metrics"]["combat"]["impact_000a_unexplained_ty0"], 1)

    def test_one_credit_per_victim_preserves_the_residual_five_percent_cap(self):
        for packets in (self.SWEEP, self.DASH):
            hit = bytes.fromhex(packets[-1][1])
            duplicate = frame(2., 0x041E, hit)
            other = frame(2., 0x041E, struct.pack(">I", 1905) + hit[4:])
            crystal = frame(3., 0x041E, hit[:14] + b"\x01" + hit[15:])
            for count, passed in ((18, False), (19, True)):
                replay = self.verify(packets, extra=duplicate + other + crystal * count)
                combat = replay["metrics"]["combat"]
                self.assertEqual(combat["impact_000a_total"], 3 + count)
                self.assertEqual(combat["impact_000a_ty0"], 3)
                self.assertEqual(combat["impact_000a_unexplained_ty0"], 1)
                self.assertEqual(replay["checks"]["impact_crystal_ty_official"]["pass"], passed)


def checks(data):
    with TemporaryDirectory() as temp:
        path = Path(temp) / "live.vgr"
        path.write_bytes(data)
        return verify_replay(path)["checks"]


class ForcedMinionTests(unittest.TestCase):
    @staticmethod
    def replay(forced_at):
        # Local Blitz d4ffff7e, minion 2517: pulled forward, then walks back.
        def at(t, x):
            return frame(t, 0x042E, struct.pack(">Iff2x", 2517, x, 1.5))

        data = frame(0, 0x03F3, hero(273, 1500, 1, 16))
        for t, x in ((1., -8.), (1.05, -5.33), (1.1, -5.7)):
            if t == forced_at:
                data += frame(t, 0x0403, struct.pack(">I4fB3x", 2517, 15., -5.33, 0., 1.5, 1))
            data += at(t, x)
        return checks(data)["minion_corr_042e_no_backjump"]["pass"]

    def test_only_the_anchor_beside_a_forced_move_is_not_a_walking_step(self):
        self.assertTrue(self.replay(1.))
        self.assertFalse(self.replay(None))


class SkyeVolleyTests(unittest.TestCase):
    def test_blitz_spellfire_refresh_requires_barrage_and_both_burn_sequences(self):
        # Blitz f6fa7ff7 #795..797, #1429..1431, #1579..1581 (chunk 26).
        # Retail ARAL 08 #7414 identifies the Barrage marker. Mortal Wounds
        # 07 #51114..15 and 04 #74576..75352 establish the wound and cadence.
        for change in ("", "mode", "item", "sale", "owner", "zone", "wound", "marker",
                       "barrage", "victim", "prior", "prior_mark", "missing", "interval", "refresh",
                       "slow", "gap", "amount", "word", "late", "seventh"):
            caster = bytearray(hero(265, 1505, 2, 22))
            struct.pack_into(">II", caster, 350, 1, 521 if change == "item" else 522)
            grant, hit = AralWireTests.grant, AralWireTests.hit
            burn = hit(1500, 1505, -21.66652, 5)
            rows = [
                (260., 0x3f3, caster), (260., 0x3f3, hero(275, 1500, 1, 17)),
                (261.75, 0x416, struct.pack(">I3fB", 1505, 1., 0., 2., 4)),
                (261.75, 0x3f2, AralWireTests.spawn(384, 1500 if change == "owner" else 1505)),
                (262.35, 0x43e, grant(1500, 1505, 28 if change == "wound" else 29, 3., 1)),
                (262.35, 0x41e, hit(1500, 1505, 59.54 if change == "barrage" else -59.54)),
                (262.35, 0x43e, grant(1501 if change == "victim" else 1500, 1505,
                                       607 if change == "marker" else 608, .2, 2)),
                (262.95, 0x43e, grant(4000, 1505, 615 if change == "zone" else 613, 4., 3)),
                (265.25, 0x430, struct.pack(">II6x", 1505, 1500)),
                (265.65, 0x43e, grant(1500, 1505, 619 if change == "prior_mark" else 618, .1, 6)),
                (265.65, 0x43e, grant(1500, 1505, 35, .1, 7)),
                (265.65, 0x41e, hit(1500, 1505, -33.15, 395 if change == "prior" else 394)),
            ]
            if change != "missing":
                rows.append((266.1 if change == "interval" else 266.15, 0x41e, burn))
            rows.extend([
                (266.65, 0x41e, burn),
                (266.95, 0x43e, grant(1500, 1505, 617 if change == "refresh" else 618, .1, 4)),
                (266.95, 0x43e, grant(1500, 1505, 35, .2 if change == "slow" else .1, 5)),
                (266.95, 0x41e, hit(1500, 1505, -33.15, 394)),
            ])
            if change == "sale":
                rows.append((267., 0x44b, struct.pack(">IIH", 1505, 1, 1)))
            for j in range(1, 8 if change == "seventh" else 7):
                if change == "gap" and j == 2:
                    continue
                t = 266.95 + .5 * j + (.05 if change == "late" and j == 6 else 0.)
                rows.append((t, 0x41e, hit(1500, 1505, -21. if change == "amount" and j == 6
                                           else -21.66652, 10 if change == "word" else 5)))
            mode = "standard_bots_solo" if change == "mode" else "blitz_bots_solo"
            result = replay_chunks(b"".join(frame(*r) for r in rows), source="manifest:" + mode)
            self.assertEqual(result["checks"]["no_dead_hero_actions"]["pass"], not change, change)

    def test_fold_spellfire_needs_the_entire_pulse_prefix_after_the_last_volley(self):
        # Fold fb73eff7, 962.65..969.35. Compare the payment cadence with
        # mortal_wounds.tsv 07 #51114 and the Kindred 615/618 definitions.
        for change in ("", "item", "owner", "zone", "wound", "marker", "slow", "gap",
                       "amount", "word", "target", "late", "sale", "heal"):
            caster = bytearray(hero(265, 1502, 1, 19))
            struct.pack_into(">II", caster, 350, 1, 521 if change == "item" else 522)
            grant = AralWireTests.grant
            hit = AralWireTests.hit
            rows = [
                (960., 0x3f3, caster), (960., 0x3f3, hero(406, 1505, 2, 22)),
                (962.65, 0x416, struct.pack(">I3fB", 1502, 1., 0., 2., 4)),
                (962.65, 0x3f2, AralWireTests.spawn(385, 1505 if change == "owner" else 1502)),
                (963.85, 0x43e, grant(4000, 1502, 613 if change == "zone" else 615, 3., 1)),
                (965.25, 0x430, struct.pack(">II6x", 1502, 1505)),
                (966.35, 0x41e, hit(1505, 1502, -14.609, 394)),
                (966.35, 0x43e, grant(1505, 1502, 28 if change == "wound" else 29, 3., 2)),
                (966.85, 0x43e, grant(1505, 1502, 619 if change == "marker" else 618, .1, 3)),
                (966.85, 0x43e, grant(1505, 1502, 35, .2 if change == "slow" else .1, 4)),
                (966.85, 0x41e, hit(1505, 1502, 14.609 if change == "heal" else -14.609, 394)),
            ]
            if change == "sale":
                rows.append((967., 0x44b, struct.pack(">IIH", 1502, 1, 1)))
            for j in range(1, 6):
                if change == "gap" and j == 2:
                    continue
                t = 966.85 + j * .5 + (.05 if change == "late" and j == 5 else 0.)
                rows.append((t, 0x41e, hit(1505 if change != "target" or j != 3 else 1501, 1502,
                                           -9. if change == "amount" and j == 5 else -9.28638,
                                           10 if change == "word" else 5)))
            result = replay_chunks(b"".join(frame(*r) for r in rows), source="manifest:standard_bots_solo")
            self.assertEqual(result["checks"]["no_dead_hero_actions"]["pass"], not change, change)

    def passes(self, hit, *, cast=1099.95, died=1100.05, selector=4, template=265,
               child=384, owner=1501, zone=613, duration=3., impact="018a0100"):
        # Round 10 very_easy, 1501 -> child 40222. The zone starts after death.
        data = frame(0, 0x03F3, hero(template, 1501, 1, 17))
        data += frame(0, 0x03F3, hero(257, 1502, 2, 18))
        events = [(died, frame(died, 0x0430, struct.pack(">II6x", 1501, 1502)))]
        if selector is not None:
            events.append((cast, frame(cast, 0x0416, struct.pack(">I3fB5x", 1501, -20.69, 0, -2., selector))))
        spawn = struct.pack(">III100xIB", child, 0xF59CDB08, 40222, owner, 242)
        events.append((cast, frame(cast, 0x03F2, spawn)))
        if zone is not None:
            grant = struct.pack(">IIeIH6x", 40222, 1501, duration, 0x95A5, zone)
            events.append((cast + 1.2, frame(cast + 1.2, 0x043E, grant)))
        body = struct.pack(">IIf", 1502, 1501, -18.0126) + bytes.fromhex(impact) + bytes(6)
        events.append((hit, frame(hit, 0x041E, body)))
        data += b"".join(packet for _, packet in sorted(events, key=lambda event: event[0]))
        return checks(data)["no_dead_hero_actions"]["pass"]

    def test_final_pulse_uses_the_actual_zone_duration_and_cadence(self):
        self.assertTrue(self.passes(1104.15))
        self.assertTrue(self.passes(1175.3, cast=1170.2, died=1171.1, duration=4.))
        self.assertTrue(self.passes(1175.4, cast=1170.2, died=1171.1, duration=4.))
        self.assertTrue(self.passes(1104.15, child=385, zone=615))
        self.assertFalse(self.passes(1104.10))
        self.assertFalse(self.passes(1104.25))
        self.assertFalse(self.passes(1175.5, cast=1170.2, died=1171.1, duration=4.))

    def test_requires_a_living_skye_cast_its_own_zone_and_volley_damage(self):
        for change in (
            dict(selector=None), dict(selector=0), dict(died=1099.9), dict(template=255),
            dict(owner=1502), dict(child=385), dict(zone=None), dict(duration=5.),
            dict(impact="000a0100"), dict(impact="018a0000"), dict(impact="00050000"),
        ):
            with self.subTest(change=change):
                self.assertFalse(self.passes(1104.15, **change))


class SkaarfBurnTests(unittest.TestCase):
    def test_blitz_ignition_after_refresh_preserves_the_victims_burn_phase(self):
        # f0f67f75 #12912..13022. 2becf48d #5637..5951 preserves the
        # half-second burn across refresh. Rank four uses B +3000/+3064.
        caster = bytearray(hero(255, 1505, 2, 22))
        struct.pack_into(">f", caster, 158, 180.)
        struct.pack_into(">f", caster, 294, 11.)
        struct.pack_into(">I", caster, 570, 4)
        opening = frame(90., 0x3f3, caster) + frame(90., 0x3f3, hero(279, 1502, 1, 19))
        burn = "000005de000005e1c1672a2300100100000000000000"
        rows = [
            (91.20, 0x41e, burn),
            (91.30, 0x43f, "000005de000005e144000000213001ed" + "00"*18),
            (91.50, 0x416, "000005e140a5426f3be7a8f8407c0a4901"),
            (91.60, 0x428, "000005e15099652940d800000100"),
            (91.70, 0x41e, burn),
            (91.85, 0x3f2, "0000017709eaf99f00009c5440a5426f3be7a8f8407c0a49" + "00"*98),
            (91.85, 0x43e, "00009c54000005e1bc000000213501eb"),
            (91.95, 0x415, "000005e1000005de0a"),
            (91.95, 0x40d, "000009504620047c0000000000681616130000000000"),
            (91.95, 0x43e, "00009c54000005e1bc000000213a01ec"),
            (91.95, 0x43e, "00009c54000005e145000000213b0027"),
            (91.95, 0x445, "00009c5400002135"),
            (91.95, 0x41e, "000005de000005de41a853c000050000000000000000"),
            (91.95, 0x41e, "000005de000005e1c31d3626000a0100000000000000"),
            (91.95, 0x43e, "000005de000005e136660000213c01e8"),
            (92.15, 0x41e, "000005de000005e1c1ac64d9000a0100000000000000"),
            (92.15, 0x43f, "000005de000005e144000000214001ed" + "00"*18),
            (92.15, 0x43e, "000005de000005e136660000214101e9"),
            (92.20, 0x41e, "000005de000005e1c269d10600050000000000000000"),
        ]
        for index, old, new in [
            (-1, "", ""), (0, "2a23", "2a24"), (0, "time", ""), (1, "01ed", "01ec"),
            (1, "2130", "0000"), (1, "4400", "4200"), (1, "05de", "05dd"), (1, "cancel", ""),
            (4, "00100100", "000a0100"), (6, "01eb", "01ec"), (11, "2135", "2136"),
            (12, "41a8", "c1a8"), (12, "05de41", "05df41"), (12, "00050000", "00050100"),
            (13, "1d36", "1d37"), (15, "ac64", "ac74"), (17, "01e9", "01e8"),
        ]:
            with self.subTest(index=index, field=old):
                data = opening
                for j, (t, op, body) in enumerate(rows):
                    if j == index:
                        if old == "time":
                            t += .05
                        elif old == "cancel":
                            data += frame(t, op, bytes.fromhex(body))
                            data += frame(t, 0x445, bytes.fromhex("000005de00002130"))
                            continue
                        else:
                            self.assertIn(old, body)
                            body = body.replace(old, new)
                    data += frame(t, op, bytes.fromhex(body))
                result = replay_chunks(data, source="manifest:blitz_bots_solo")
                self.assertEqual(result["checks"]["no_premature_0ms_ranged_bonus"]["pass"], index < 0)

    def test_blitz_goop_ignition_during_basic_requires_pool_and_damage_chain(self):
        # f57feffc #20421..20602. Retail 2becf48d #5659..61, #5706..08,
        # #5805..07, Ability__Skaarf__B Damage +3000 and DamageOverTime +3064.
        rows = [
            (148.25, 0x416, "000005dc41de53f63be7a8f840bfe5d701"),
            (148.35, 0x428, "000005dc5099652940d800000100"),
            (148.60, 0x3f2, "0000017709eaf99f00009c6341de53f63be7a8f840bfe5d7" + "00"*98),
            (148.60, 0x43e, "00009c63000005dcbc000000238401eb"),
            (148.60, 0x41e, "000005df000005dcc1a472eb00100100000000000000"),
            (148.70, 0x415, "000005dc000005df0b"),
            (148.70, 0x40d, "00000990fed27c480000000000681111140000000000"),
            (148.70, 0x43e, "00009c63000005dcbc000000238901ec"),
            (148.70, 0x43e, "00009c63000005dc45000000238a0027"),
            (148.70, 0x445, "00009c6300002384"),
            (148.70, 0x41e, "000005df000005dcc357793b000a0100000000000000"),
            (148.70, 0x43e, "000005df000005dc36660000238b01e8"),
            (148.90, 0x41e, "000005df000005dcc1ec9931000a0100000000000000"),
            (148.90, 0x43f, "000005df000005dc44000000239001ed" + "00"*18),
            (148.90, 0x43e, "000005df000005dc36660000239101e9"),
            (149.10, 0x41e, "000005df000005dcc24e64a300050000000000000000"),
        ]
        for change in ("", "level", "power", "rank", "point", "debit", "pool", "oil", "burn", "fire",
                       "duration", "cancel", "burst", "slow", "tick", "payment", "refresh", "handle", "mode"):
            caster = bytearray(hero(255, 1500, 1, 17))
            struct.pack_into(">f", caster, 158, 195. + (change == "power"))
            struct.pack_into(">f", caster, 294, 12. - (change == "level"))
            struct.pack_into(">I", caster, 570, 4 - (change == "rank"))
            data = frame(140., 0x3f3, caster) + frame(140., 0x3f3, hero(279, 1503, 2, 20))
            for j, (t, op, body) in enumerate(rows):
                for mutation, index, old, new in [
                    ("point", 0, "53f6", "53f7"), ("debit", 1, "6529", "6528"),
                    ("pool", 2, "0177", "0176"), ("oil", 3, "01eb", "01ec"),
                    ("burn", 4, "a472", "a471"), ("fire", 7, "05dc", "05dd"),
                    ("duration", 8, "4500", "4400"), ("cancel", 9, "2384", "2385"),
                    ("burst", 10, "5779", "5778"), ("slow", 11, "01e8", "01e9"),
                    ("payment", 12, "ec99", "ec90"), ("refresh", 13, "01ed", "01eb"),
                    ("handle", 14, "2391", "2390"),
                ]:
                    if (change, j) == (mutation, index):
                        body = body.replace(old, new)
                data += frame(t + (.05 if change == "tick" and j == 12 else 0), op, bytes.fromhex(body))
            source = "manifest:standard_bots_solo" if change == "mode" else "manifest:blitz_bots_solo"
            result = replay_chunks(data, source=source)
            self.assertEqual(result["checks"]["no_premature_0ms_ranged_bonus"]["pass"], not change, change)

    def test_fold_burn_needs_successive_live_goop_contacts(self):
        # Retail 2becf48d #4565..66, #4621..22, #4670. Fold sends
        # each same-target pair in slow, burn order.
        def audit(*, target=1501, source=1504, duration=4., slow=.4, instance=44,
                  refresh=11.2, pulse=15., word=16, first=True):
            grant = AralWireTests.grant
            data = frame(0., 0x3f3, hero(255, 1504, 1, 20))
            data += frame(0., 0x3f3, hero(257, 1501, 2, 17))
            data += frame(10., 0x430, struct.pack(">II6x", 1504, 1501))
            if first:
                data += frame(11., 0x43e, grant(1501, 1504, 489, .4, 41))
                data += frame(11., 0x43e, grant(1501, 1504, 493, 4., 42))
            data += frame(refresh, 0x43e, grant(target, source, 489, slow, 43))
            data += frame(refresh, 0x43f, grant(1501, 1504, 493, duration, instance) + bytes(18))
            data += frame(pulse, 0x41e, AralWireTests.hit(1501, 1504, -14.625, word))
            result = replay_chunks(data, source="manifest:standard_bots_solo")
            return result["checks"]["no_dead_hero_actions"]["pass"]

        self.assertTrue(audit())
        for change in (dict(target=1500), dict(source=1501), dict(duration=4.5), dict(slow=.5),
                       dict(instance=41), dict(refresh=11.25), dict(pulse=15.3), dict(word=10),
                       dict(first=False)):
            self.assertFalse(audit(**change), change)

    CONTACT = "000a0100"
    BURN = "00100100"

    def passes(self, *hits, template=255):
        data = frame(0, 0x03F3, hero(template, 1504, 1, 20))
        data += frame(0, 0x03F3, hero(257, 1501, 2, 17))
        events = [(10., frame(10., 0x0430, struct.pack(">II6x", 1504, 1501)))]
        for t, target, word in hits:
            body = struct.pack(">IIf", target, 1504, -20.) + bytes.fromhex(word) + bytes(6)
            events.append((t, frame(t, 0x041E, body)))
        data += b"".join(packet for _, packet in sorted(events, key=lambda event: event[0]))
        return checks(data)["no_dead_hero_actions"]["pass"]

    def test_ignited_pool_requires_timed_slow_and_burn_on_the_same_target(self):
        from verify_wire_contract import SkaarfBurns
        for victim, start, expected in [(1501, 11., True), (1500, 11., False), (1501, 14.5, False)]:
            e = SkaarfBurns({1504: {"template": 255}})
            rows = [(0, start, 0x43e, AralWireTests.grant(victim, 1504, 489, .4, 42)),
                    (0, start, 0x43e, AralWireTests.grant(1501, 1504, 493, 4., 43))]
            e.observe_goop(rows, 1, 10.)
            self.assertEqual(e.active(1504, 1501, start+4.), expected)
            self.assertFalse(e.active(1504, 1501, start+4.1))

    def test_weapon_hit_only_refreshes_an_active_burn_on_the_same_target(self):
        weapon = (13.5, 1501, "00050000")
        pulse = (17.5, 1501, self.BURN)
        self.assertFalse(self.passes(weapon, pulse))
        self.assertFalse(self.passes((10.5, 1505, self.CONTACT), weapon, pulse))
        self.assertFalse(self.passes((9., 1501, self.CONTACT), weapon, pulse))
        self.assertTrue(self.passes((10.5, 1501, self.CONTACT), weapon, pulse))
        self.assertFalse(self.passes((10.5, 1501, self.CONTACT), (13.5, 1501, self.BURN), pulse))

    def test_a_dead_skaarfs_burn_lasts_four_seconds_from_a_timely_contact(self):
        contact = (13.5, 1501, self.CONTACT)
        self.assertTrue(self.passes(contact, (17.5, 1501, self.BURN)))
        # Contacts from before the death bound the burn as well.
        self.assertTrue(self.passes((13.5, 1501, self.BURN)))
        self.assertFalse(self.passes((14.5, 1501, self.BURN)))
        for late in (
            [contact, (17.6, 1501, self.BURN)],
            [contact, (14.5, 1505, self.BURN)],
            [contact, (14.5, 1501, self.CONTACT)],
            [contact, (14.5, 1501, self.CONTACT), (18.2, 1501, self.BURN)],
        ):
            with self.subTest(late=late):
                self.assertFalse(self.passes(*late))
        self.assertFalse(self.passes(contact, (14.5, 1501, self.BURN), template=259))

    def test_pre_death_ignited_goop_pool_bounds_contact_and_follow_up_burn(self):
        def run(ignited_at=9.5, pool_dur=5.0, pool_tpl=375, destroy_at=None, hits=()):
            data = frame(0, 0x03F3, hero(255, 1504, 1, 20))
            data += frame(0, 0x03F3, hero(257, 1501, 2, 17))
            pool_spawn = struct.pack(">III", pool_tpl, 0, 40016) + bytes(110)
            events = [
                (9.0, frame(9.0, 0x03F2, pool_spawn)),
                (ignited_at, frame(ignited_at, 0x043E, AralWireTests.grant(40016, 1504, 492, -1.0, 10))),
                (ignited_at, frame(ignited_at, 0x043E, AralWireTests.grant(40016, 1504, 39, pool_dur, 11))),
                (10.0, frame(10.0, 0x0430, struct.pack(">II6x", 1504, 1501))),
            ]
            if destroy_at is not None:
                events.append((destroy_at, frame(destroy_at, 0x040B, struct.pack(">IH", 40016, 0))))
            for t, target, word in hits:
                body = struct.pack(">IIf", target, 1504, -20.0) + bytes.fromhex(word) + bytes(6)
                events.append((t, frame(t, 0x041E, body)))
            data += b"".join(packet for _, packet in sorted(events, key=lambda event: event[0]))
            return checks(data)["no_dead_hero_actions"]["pass"]

        # Ignited at 9.5 (expires 14.5), Skaarf dies at 10.0, target enters at 14.3 (>4s after death)
        # and burns through 18.3 (4.0s Fan the Flames).
        self.assertTrue(run(
            destroy_at=14.5,
            hits=[(14.3, 1501, self.CONTACT), (14.8, 1501, self.BURN), (18.3, 1501, self.BURN)],
        ))
        # Burn beyond 4.0s from the pool contact fails.
        self.assertFalse(run(
            destroy_at=14.5,
            hits=[(14.3, 1501, self.CONTACT), (18.4, 1501, self.BURN)],
        ))
        # Pool contact after 0x040B pool destruction fails.
        self.assertFalse(run(
            destroy_at=14.0,
            hits=[(14.3, 1501, self.CONTACT)],
        ))
        # Pool contact after the 5.0s ignited lifetime expires fails.
        self.assertFalse(run(
            hits=[(14.6, 1501, self.CONTACT)],
        ))
        # Post-death ignition cannot arm a dead pool.
        self.assertFalse(run(
            ignited_at=10.5,
            hits=[(14.3, 1501, self.CONTACT)],
        ))
        # Over-long (>5.0s) lifetime or non-pool template cannot arm a dead pool.
        self.assertFalse(run(pool_dur=6.0, hits=[(14.3, 1501, self.CONTACT)]))
        self.assertFalse(run(pool_tpl=376, hits=[(14.3, 1501, self.CONTACT)]))
        # Weapon hit after 4.0s is still rejected even while an ignited pool is active.
        self.assertFalse(run(
            destroy_at=14.5,
            hits=[(14.3, 1501, "00050000")],
        ))


def inara_spawn(x, z, flat=0.0):
    body = bytearray(hero(440, 1502, 1, 15)[:746])
    struct.pack_into(">fff", body, 18, x, 0, z)
    struct.pack_into(">ff", body, 74, 4.0, flat)
    return body


class RiseRecallWalkTests(unittest.TestCase):
    def stationary_respawn(
        self, *, op=0x0432, start=1140., prior=False, x=101., team=2,
        interrupt=False, correction=(55.740383, 22.084240), source="manifest:5v5_bots_solo",
    ):
        # Local enemy Tony, first outbound order on the checkpoint tick.
        first = frame(1130., 0x03F3, hero(925, 1500, 1, 14))
        first += frame(1130., 0x03F3, hero(397, 1505, team, 21))
        first += frame(1139.8, op, bytes.fromhex("000005e142ca000000000000c0400000000000000000"))
        order = bytes.fromhex("1542619f1441afbeec")
        if prior:
            first += frame(1139.9, 0x03F8, order)
        actor = bytearray(hero(397, 1505, team, 21))
        struct.pack_into(">fff", actor, 18, x, .06, -3.)
        struct.pack_into(">ff", actor, 74, 3.9, 1.)
        second = frame(1140., 0x03F3, actor)
        if start is not None:
            second += frame(start, 0x03F8, order)
        if interrupt:
            second += frame(1141., 0x041E, struct.pack(">IIfHB7x", 1500, 1505, -5., 5, 0))
        second += frame(1148.6, 0x03F8, struct.pack(">Bff5x", 21, 48.60535, 21.96822))
        second += frame(1148.6, 0x042E, struct.pack(">Iff2x", 1505, *correction))
        return checkpoint_metrics(first, second, source)["corr_042e_gt5u_jumps"]

    def test_stationary_respawn_requires_first_order_at_the_same_fountain_checkpoint(self):
        self.assertEqual(self.stationary_respawn(), 0)
        for case in (
            dict(op=0x0409), dict(x=100.95), dict(prior=True), dict(start=None),
            dict(start=1140.05), dict(interrupt=True), dict(team=1),
            dict(source="raw-vgr"), dict(correction=(48., 22.084240)),
        ):
            with self.subTest(case=case):
                self.assertEqual(self.stationary_respawn(**case), 1)

    def correction(
        self, *, early=False, team=2, viewer=1, source="manifest:5v5_bots_solo",
        omit=None, timeout_instance=0x31000C, checkpoint_pos=None, teleport=(101., -3.),
        first_order=None, destination=(56.40535, 21.96822), correction=None, interrupt=False,
        explicit_boost=None,
    ):
        # suite43/medium: the two enemy Tony returns straddle checkpoints.
        if early:
            t, recall, pos, flat = 190., 187.20, (91.914612, 2.086841), 0.
            observed = (55.790379, 22.085052)
        else:
            t, recall, pos, flat = 1200., 1199.45, (101., -3.), 1.
            observed = (55.740383, 22.084240)
        actor = 1505
        first = frame(t - 10, 0x03F3, hero(925, 1500, viewer, 14))
        first += frame(t - 10, 0x03F3, hero(397, actor, team, 21))
        events = [
            (recall - 3.95, 0x043E, struct.pack(">IIeIH6x", actor, actor, 4., 0x31000C, 25)),
            (recall, 0x0446, struct.pack(">II6x", actor, timeout_instance)),
            (recall, 0x0409, struct.pack(">Ifff6x", actor, teleport[0], .06, teleport[1])),
            (recall, 0x041E, struct.pack(">IIfHB7x", actor, actor, 309., 5, 0)),
            (recall, 0x0445, struct.pack(">II6x", actor, 0x31000C)),
        ]
        for when, op, body in events:
            if op != omit:
                first += frame(when, op, body)
        spawn = bytearray(hero(397, actor, team, 21))
        x, z = checkpoint_pos or pos
        struct.pack_into(">fff", spawn, 18, x, .06, z)
        struct.pack_into(">ff", spawn, 74, 3.9, flat)
        second = frame(t, 0x03F3, spawn)
        if explicit_boost is not None:
            second += frame(t, 0x043E, struct.pack(">IIeIH6x", actor, actor, 5., 100, explicit_boost))
        if omit != 0x03F8:
            start = first_order if first_order is not None else (t if early else t + .25)
            second += frame(start, 0x03F8, struct.pack(">Bff", 21, *destination))
        if interrupt:
            second += frame(t + .5, 0x041E, struct.pack(">IIfHB7x", actor, 1500, -65., 5, 0))
        # The next order at the correction tick cannot establish the earlier walk.
        second += frame(t + 8.85, 0x03F8, struct.pack(">Bff", 21, 48.60535, 21.96822))
        second += frame(t + 8.85, 0x042E, struct.pack(">Iff2x", actor, *(correction or observed)))
        return checkpoint_metrics(first, second, source)["corr_042e_gt5u_jumps"]

    def test_hidden_recall_counts_one_decaying_window_for_both_departures(self):
        self.assertEqual(self.correction(early=True), 0)
        self.assertEqual(self.correction(), 0)
        # 43.61u walk budget + 5.17625u decay + existing 5u tolerance.
        self.assertEqual(self.correction(correction=(47.20, -3.)), 1)

    def test_explicit_speed_and_homeguard_evidence_do_not_stack(self):
        for definition, x in [(253, 14.), (279, 23.)]:
            with self.subTest(definition=definition):
                self.assertEqual(self.correction(explicit_boost=definition, correction=(x, -3.)), 1)

    def test_recall_evidence_is_local_alive_team_specific_and_interruptible(self):
        for op in (0x043E, 0x0446, 0x0409, 0x041E, 0x0445, 0x03F8):
            with self.subTest(omit=op):
                self.assertEqual(self.correction(omit=op), 1)
        for case in [
            dict(timeout_instance=0x31000D),
            dict(team=1, viewer=2),
            dict(viewer=2),
            dict(teleport=(-101., -3.)),
            dict(checkpoint_pos=(101., -15.)),
            dict(destination=(99., 1.)),
            dict(first_order=1205.),
            dict(interrupt=True),
            dict(source="raw-vgr"),
            dict(source="manifest:blitz_bots_solo"),
        ]:
            with self.subTest(case=case):
                self.assertEqual(self.correction(**case), 1)

    def walk_home(
        self, *, omit=None, departure=1738.95, offset=0., flat=1., interrupt=False,
        replay_goal=(56.40535, 21.96822357), correction=(55.740383, 22.084240),
        source="manifest:5v5_bots_solo",
    ):
        # suite45/very_easy: this return has no Withdraw or teleport. The
        # checkpoint is 21 boosted steps (7.2975u) beyond the fountain stop.
        spawn = bytearray(hero(397, 1505, 2, 21))
        struct.pack_into(">fff", spawn, 18, 62.391014, .06, 18.616905)
        struct.pack_into(">ff", spawn, 74, 3.9, 1.)
        first = frame(1730., 0x03F3, hero(925, 1500, 1, 14))
        first += frame(1730., 0x03F3, spawn)
        for label, t, op, body in [
            ("arrival", 1730., 0x03F8, "1542ca0000c0400000"),
            ("stop", 1738.20, 0x03FB, "000005e142ca00003d75be29c0400000000000000000"),
            ("heal", 1738.50, 0x041E, "000005e1000005e14321ad0800050000000000000000"),
            ("departure", departure, 0x03F8, "1542619f1441afbeec0000000000"),
        ]:
            if label != omit:
                first += frame(t, op, bytes.fromhex(body))
        if interrupt:
            first += frame(1739.5, 0x041E, struct.pack(">IIfHB7x", 1505, 1500, -65., 5, 0))
        struct.pack_into(">fff", spawn, 18, 94.632645 + offset, .06, .56506234)
        struct.pack_into(">ff", spawn, 74, 3.9, flat)
        second = frame(1740., 0x03F3, spawn)
        if omit != "reissue":
            second += frame(1740., 0x03F8, struct.pack(">Bff", 21, *replay_goal))
        second += frame(1747.55, 0x03F8, struct.pack(">Bff5x", 21, 48.60535, 21.96822))
        second += frame(1747.55, 0x042E, struct.pack(">Iff2x", 1505, *correction))
        return checkpoint_metrics(first, second, source)["corr_042e_gt5u_jumps"]

    def test_walked_home_requires_measured_spawn_speed_and_the_same_order(self):
        self.assertEqual(self.walk_home(), 0)
        for missing in ("arrival", "stop", "heal", "departure", "reissue"):
            with self.subTest(missing=missing):
                self.assertEqual(self.walk_home(omit=missing), 1)
        for case in [
            dict(departure=1739.),
            dict(departure=1738.951),
            dict(offset=.01),
            dict(flat=.5),
            dict(replay_goal=(56.5, 21.96822)),
            dict(interrupt=True),
            dict(source="raw-vgr"),
            dict(correction=(52., 22.084240)),  # Exceeds even the single decay window.
        ]:
            with self.subTest(case=case):
                self.assertEqual(self.walk_home(**case), 1)

    def reissued_departure(
        self, *, recall, omit=None, delay=0., offset=0., target=None,
        extra=False, gain=.3, purchase=786.45, base=3.9, interrupt=False,
        source="manifest:5v5_bots_solo",
    ):
        # Both local enemy Tony returns leave the fountain before the seek.
        # Keep the recorded positions independent of the distance calculation.
        if recall:
            pt, launch, end = 790., 788.55, 798.45
            position = "42ba2f703d75c28f3fb6b261"  # 29 ticks after buying boots
            correction = "000005e1425f19fd41b0adb00000"
            events = [
                (782.15, 0x043E, "000005e1000005e144000031000c0019000000000000"),
                (786.10, 0x0446, "000005e10031000c000000000000"),
                (786.10, 0x0409, "000005e142ca00003d75c28fc0400000000000000000"),
                (786.10, 0x041E, "000005e1000005e14413600000050000000000000000"),
                (786.10, 0x0445, "000005e10031000c000000000000"),
                (purchase, 0x041C, struct.pack(">IIfBBB7x", 1505, 0xFFFFFFFF, gain, 18, 1, 0).hex()),
            ]
        else:
            pt, launch, end = 610., 608.25, 618.85
            position = "42b7d4483d75c28f40058ecc"  # 35 ticks after respawning
            correction = "000005e1425f295941b0ae300000"
            events = [
                (607.85, 0x0409, "000005e142ca000000000000c0400000010000000000"),
                (608.15, 0x0432, "000005e142ca000000000000c0400000000000000000"),
            ]
        spawn = bytearray(hero(397, 1505, 2, 21))
        struct.pack_into(">f", spawn, 74, base)
        first = frame(pt - 10, 0x03F3, hero(925, 1500, 1, 14))
        first += frame(pt - 10, 0x03F3, spawn)
        goal = "1542619f1441afbeec"
        events.append((launch + delay, 0x03F8, goal + "0000000000"))
        if extra:
            events.append((launch + .1, 0x03F8, goal))
        if interrupt:
            events.append((launch + .2, 0x041E, struct.pack(">IIfHB7x", 1505, 1500, -65., 5, 0).hex()))
        for when, op, data in sorted(events, key=lambda entry: entry[0]):
            if op != omit:
                first += frame(when, op, bytes.fromhex(data))
        spawn[18:30] = bytes.fromhex(position)
        x = struct.unpack_from(">f", spawn, 18)[0]
        struct.pack_into(">f", spawn, 18, x + offset)
        struct.pack_into(">ff", spawn, 74, 3.9, .3 if recall else 0.)
        second = frame(pt, 0x03F3, spawn)
        second += frame(pt, 0x03F8, bytes.fromhex(target or goal))
        second += frame(end, 0x03F8, bytes.fromhex("1542426be141afbeec0000000000"))
        second += frame(end, 0x042E, bytes.fromhex(correction))
        return checkpoint_metrics(first, second, source)["corr_042e_gt5u_jumps"]

    def test_respawn_and_recall_reissue_require_the_exact_boosted_segment(self):
        for recall in (False, True):
            self.assertEqual(self.reissued_departure(recall=recall), 0)
            for case in [
                dict(omit=0x03F8), dict(delay=.05), dict(delay=.001), dict(offset=.01),
                dict(target="1542619f1541afbeec"), dict(base=3.8), dict(extra=True),
                dict(interrupt=True), dict(source="raw-vgr"),
            ]:
                with self.subTest(recall=recall, case=case):
                    self.assertEqual(self.reissued_departure(recall=recall, **case), 1)
        # The pending 0409 on death alone is not evidence of a return.
        self.assertEqual(self.reissued_departure(recall=False, omit=0x0432), 1)
        for case in [
            dict(omit=0x0409), dict(omit=0x0446), dict(omit=0x041E), dict(omit=0x0445),
            dict(omit=0x041C), dict(gain=.4), dict(purchase=788.55), dict(purchase=788.6),
        ]:
            with self.subTest(case=case):
                self.assertEqual(self.reissued_departure(recall=True, **case), 1)

    def redirected(self, *orders, launch=True, correction=None):
        # Very Easy, Tony: 13 boosted steps before the seek. The next
        # command changes lane waypoint 5.75 seconds after the reissue.
        spawn = bytearray(hero(397, 1505, 2, 21))
        struct.pack_into(">f", spawn, 74, 3.9)
        first = frame(240., 0x03F3, hero(925, 1500, 1, 14))
        first += frame(240., 0x03F3, spawn)
        for t, op, data in [
            (243.75, 0x043E, "000005e1000005e144000031000c0019000000000000"),
            (247.70, 0x0446, "000005e10031000c000000000000"),
            (247.70, 0x0409, "000005e142ca00003d75c28fc0400000000000000000"),
            (247.70, 0x041E, "000005e1000005e143aec00000050000000000000000"),
            (247.70, 0x0445, "000005e10031000c000000000000"),
        ]:
            first += frame(t, op, bytes.fromhex(data))
        goal = bytes.fromhex("15427c805c41cdfc5c")
        if launch:
            first += frame(249.35, 0x03F8, goal + bytes(5))
        spawn[18:30] = bytes.fromhex("42c3d6bc3d75c28fbf2966b0")
        second = frame(250., 0x03F3, spawn) + frame(250., 0x03F8, goal)
        second += b"".join(orders)
        second += frame(258.4, 0x03F8, bytes.fromhex("1542619f1441afbeec0000000000"))
        second += frame(258.4, 0x042E, correction or bytes.fromhex("000005e14279de3a419a4bfc0000"))
        return checkpoint_metrics(first, second)["corr_042e_gt5u_jumps"]

    def test_outward_redirects_do_not_extend_or_restart_the_credit(self):
        goal = bytes.fromhex("15427c805c4198b4ae0000000000")
        redirect = frame(255.75, 0x03F8, goal)
        later = frame(256., 0x03F8, struct.pack(">Bff5x", 21, 56.40535, 21.96822))
        self.assertEqual(self.redirected(redirect), 0)
        self.assertEqual(self.redirected(frame(255., 0x03F8, goal), later), 0)
        self.assertEqual(self.redirected(redirect, launch=False), 1)
        # The distance here needs more than one 5.17625u credit plus 5u tolerance.
        farther = struct.pack(">Iff2x", 1505, 57.467, 19.2871)
        self.assertEqual(self.redirected(redirect, later, correction=farther), 1)
        for order in [
            frame(254.95, 0x03F8, goal),
            frame(255.001, 0x03F8, goal),
            frame(255.75, 0x03F9, struct.pack(">BfffB", 21, 63.12535, 0., 19.08822, 1)),
            frame(255.75, 0x03F8, struct.pack(">Bff5x", 21, 101., -3.)),
            frame(255.75, 0x03F8, struct.pack(">Bff5x", 21, 80., 11.)),
            redirect + redirect,
        ]:
            with self.subTest(order=order):
                self.assertEqual(self.redirected(order), 1)

    def test_collinear_outbound_waypoint_continuation_within_homeguard_window(self):
        # very_easy Idris 1507: respawns at (101, 3), departs to mid-lane waypoint (75.25, 4.15),
        # checkpoint at (91.63, 3.42), reaches (75.25, 4.15) at +2.90s and continues straight to (15.49, 2.59).
        spawn = bytearray(hero(273, 1507, 2, 22))
        struct.pack_into(">ff", spawn, 74, 4.0, 0.0)
        first = frame(180., 0x03F3, hero(925, 1500, 1, 14))
        first += frame(180., 0x03F3, spawn)
        first += frame(187.45, 0x0409, struct.pack(">IfffB5x", 1507, 101.0, 0.0, 3.0, 1))
        first += frame(187.75, 0x0432, struct.pack(">Ifff6x", 1507, 101.0, 0.0, 3.0))
        first += frame(188.45, 0x03F8, struct.pack(">Bff5x", 22, 75.25, 4.15))
        # Exact 31 boosted steps from (101, 3) toward (75.25, 4.15) at 4.0 + 2.05 = 6.05 u/s.
        dx, dz = 75.25 - 101.0, 4.15 - 3.0
        dist = math.hypot(dx, dz)
        walked = 31 * 6.05 / 20.0
        px, pz = 101.0 + dx * walked / dist, 3.0 + dz * walked / dist
        struct.pack_into(">fff", spawn, 18, px, 0.0, pz)
        second = frame(190., 0x03F3, spawn)
        second += frame(190., 0x03F8, struct.pack(">Bff5x", 22, 75.25, 4.15))
        second += frame(192.90, 0x03F8, struct.pack(">Bff5x", 22, 15.49, 2.59))
        second += frame(198.85, 0x03F8, struct.pack(">Bff5x", 22, 48.43, 4.93))
        second += frame(199.75, 0x03F8, struct.pack(">Bff5x", 22, 32.83, 5.95))
        second += frame(199.75, 0x042E, struct.pack(">Iff2x", 1507, 47.33, 5.81))
        self.assertEqual(checkpoint_metrics(first, second)["corr_042e_gt5u_jumps"], 0)
        # Turning sharply off-ray before 5s must still be rejected.
        turned = frame(190., 0x03F3, spawn)
        turned += frame(190., 0x03F8, struct.pack(">Bff5x", 22, 75.25, 4.15))
        turned += frame(192.90, 0x03F8, struct.pack(">Bff5x", 22, 50.0, 35.0))
        turned += frame(199.75, 0x042E, struct.pack(">Iff2x", 1507, 47.33, 5.81))
        self.assertEqual(checkpoint_metrics(first, turned)["corr_042e_gt5u_jumps"], 1)


class OblivionReleaseTests(unittest.TestCase):
    def test_rise_oblivion_and_basic_require_distinct_payments_across_seek(self):
        from verify_wire_contract import HERO_SHIELD_OFFSET, oblivion_release

        for change in ("", "owner", "point", "debit", "timer", "early", "sleep", "victim",
                       "damage", "shield", "duplicate", "cancel", "destroy", "slot", "basic",
                       "seek", "remainder", "heal"):
            child = bytearray(126)
            struct.pack_into(">III", child, 0, 277, 0, 40456)
            struct.pack_into(">fff", child, 12, 18., 0., 53.)
            struct.pack_into(">I", child, 112, 1502 if change == "owner" else 1505)
            victim = bytearray(hero(267, 1504, 1, 16))
            struct.pack_into(">3f", victim, HERO_SHIELD_OFFSET, 55., 25. + (change == "shield"), 0.)
            grant = AralWireTests.grant
            damage = -249. if change == "damage" else -250.
            rows = [
                (145, 1459., 0x41d, struct.pack(">IfBBB", 1505, -159. if change == "debit" else -160., 2, 0, 1)),
                (145, 1459., 0x3fb, struct.pack(">IfffB", 1505, 29., 0., 53., 0)),
                (145, 1459., 0x416, struct.pack(">IfffB", 1505, 18. + (change == "point"), 0., 53., 4)),
                (145, 1459.45, 0x3f2, child),
                (145, 1459.45 if change != "early" else 1459.40, 0x43e,
                 grant(40456, 1505, 770, .9 if change == "timer" else 1., 73275)),
                (146, 1460., 0x3f3, hero(276, 1505, 2, 21)),
                (146, 1460., 0x3f3, victim),
                (146, 1460., 0x3f2, child),
                (146, 1460., 0x43f, grant(40456, 1505, 770, .5 if change == "remainder" else .45,
                                          73275 + (change == "seek")) + struct.pack(">H16x", 1)),
                (146, 1460.45, 0x40d, struct.pack(">IIIH3B", 14330, 0x45f6bf58, 0, 95, 21, 21, 16 + (change == "slot"))),
                (146, 1460.45, 0x43e, grant(1504 + (change == "victim"), 1505, 771, 3. - (change == "sleep"), 73323)),
                (146, 1460.45, 0x41e, struct.pack(">IIfHBB", 1504, 1505, damage, 10, 1, 0)),
                (146, 1460.45, 0x445, struct.pack(">II", 40456, 73275 + (change == "cancel"))),
                (146, 1460.45, 0x40b, struct.pack(">I", 40456 + (change == "destroy"))),
                (146, 1460.85, 0x41e, struct.pack(">IIfHBB", 1504, 1505, 198. if change == "heal" else -198.,
                                                 5 + (change == "basic"), 0, 0)),
            ]
            if change == "duplicate":
                rows.insert(12, rows[11])
            rows = [(c, struct.unpack(">f", struct.pack(">f", t))[0], op, b) for c, t, op, b in rows]
            self.assertEqual(oblivion_release(rows, 9, 1505, 1504, damage, rows[-1][1]), not change, change)


class VanguardWalkTests(unittest.TestCase):
    def test_fold_paired_vanguard_after_dismiss_only_covers_remaining_steps(self):
        karas = bytearray(hero(926, 1501, 2, 18))
        struct.pack_into(">f", karas, 74, 6.)
        start = frame(700., 0x3f3, karas) + frame(700., 0x3f3, hero(257, 1503, 2, 19))
        for change in ("", "prefix", "short", "cancel", "unpaired"):
            with self.subTest(change=change):
                data = frame(710., 0x3f3, karas)
                if change != "prefix":
                    data += frame(710., 0x470, b"\0")
                t = 710.2 if change == "short" else 710.05
                data += frame(t, 0x43e, bytes.fromhex("000005dd000005df400000003d020207"))
                if change != "unpaired":
                    data += frame(t, 0x43e, bytes.fromhex("000005dd000005df400000003d030206"))
                if change == "cancel":
                    data += frame(710.25, 0x445, struct.pack(">II", 1501, 0x3d02))
                data += frame(710.45, 0x42e, struct.pack(">Iff", 1501, 3.775, 0.))
                result = replay_chunks(start, data, source="manifest:standard_bots_solo")
                self.assertEqual(result["checks"]["abs_walk_speed_within_cap"]["pass"], not change)

    def test_fold_normal_cap_separates_only_the_paired_allied_vanguard(self):
        for change in ("", "caster", "side", "barrier", "duration", "duplicate", "late", "cancel", "distance"):
            ally = bytearray(hero(243, 1505, 2, 21))
            struct.pack_into(">f", ally, 74, 5.9)
            data = frame(660., 0x3f3, ally)
            data += frame(660., 0x3f3, hero(397 if change == "caster" else 257, 1503,
                                           1 if change == "side" else 2, 19))
            data += frame(668.75, 0x43e, bytes.fromhex("000005e1000005df4000000039d80207"))
            data += frame(668.8 if change == "late" else 668.75, 0x43e, AralWireTests.grant(
                1505, 1503, 519 if change == "barrier" else 518, 1. if change == "duration" else 2.,
                14808 if change == "duplicate" else 14809))
            if change == "cancel":
                data += frame(668.95, 0x445, struct.pack(">II", 1505, 14808))
            data += frame(669., 0x42e, struct.pack(">Iff", 1505, 10., 10.))
            data += frame(669.85, 0x3fb, struct.pack(">IfffB", 1505, 16.8 if change == "distance" else 16.715, 0., 10., 0))
            result = replay_chunks(data, source="manifest:standard_bots_solo")
            self.assertEqual(result["checks"]["abs_walk_speed_within_cap"]["pass"], not change, change)

    def test_empty_clip_needs_all_overrides_and_ends_with_the_speed_grant(self):
        for change in ("", "actor", "override", "late", "duration", "cancel", "speed"):
            actor = bytearray(hero(915 if change != "actor" else 397, 1500, 2, 16))
            struct.pack_into(">f", actor, 74, 4.8)
            data = frame(0, 0x03f3, actor)
            data += frame(42., 0x43e, bytes.fromhex("000005dc000005dc400000000e8904b8000000000000"))
            for slot in (8, 9, 10):
                data += frame(42., 0x41a, struct.pack(">IIIB", 1500, slot, 3, int(change == "override")))
            data += frame(42., 0x43e, AralWireTests.grant(1500, 1500, 1209, 1. if change == "duration" else 2., 3722))
            data += frame(42.05 if change == "late" else 42., 0x43e, AralWireTests.grant(1500, 1500, 1205, 2., 3720))
            if change == "cancel":
                data += frame(42.1, 0x445, struct.pack(">II", 1500, 3722))
            data += frame(42.5, 0x42e, struct.pack(">Iff", 1500, 10., 10.))
            data += frame(43.5, 0x3fb, struct.pack(">IfffB", 1500, 16. if change == "speed" else 15.3, 0., 10., 0))
            # Fold, Rise and Standard Blitz use the same controller sequence
            # as the final round in 8033dd36 #1941..1946.
            for mode in ("5v5_bots_solo", "standard_bots_solo", "blitz_bots_solo", "blitz_pvp_pure"):
                with self.subTest(mode=mode, change=change):
                    metrics = replay_chunks(data, source="manifest:" + mode)["metrics"]["movement"]
                    self.assertEqual(metrics["walk_segments_over_10pct_fast"], int(bool(change)))

    def walk(self, *, source=257, team=1, cancel=False, distance=5.181):
        # Solo Rise. Tony is slowed to 2.94 u/s. Ardan's local speed
        # buff adds 2 u/s only after he arrives at 1644.45.
        tony = bytearray(hero(397, 1506, 1, 17))
        struct.pack_into(">fff", tony, 18, -2.018, 0, 29.77)
        struct.pack_into(">f", tony, 74, 2.94)
        start = frame(1640, 0x03F3, tony)
        start += frame(1640, 0x03F3, hero(source, 1504, team, 16))
        start += frame(1644.15, 0x042E, struct.pack(">Iff2x", 1506, -2.018, 29.77))
        buff = struct.pack(">IIeIH6x", 1506, 1504, 2.0, 4196206, 519)
        start += frame(1644.45, 0x043E, buff)
        if cancel:
            start += frame(1644.6, 0x0445, struct.pack(">II6x", 1506, 4196206))
        stop = struct.pack(">IfffB5x", 1506, -2.018 + distance, 0, 29.77, 0)
        start += frame(1645.35, 0x03FB, stop)
        return checkpoint_metrics(start, frame(1650, 0x0470, b"\0"))

    def test_only_the_active_part_of_allied_vanguard_extends_the_walk(self):
        valid = self.walk()
        self.assertEqual(valid["walk_segments_evaluated"], 1)
        self.assertEqual(valid["walk_segments_over_10pct_fast"], 0)
        for case in [
            dict(source=397),
            dict(team=2),
            dict(cancel=True),
            dict(distance=6.1),
        ]:
            self.assertEqual(self.walk(**case)["walk_segments_over_10pct_fast"], 1)


class ForcedMoveCheckpointTests(unittest.TestCase):
    def movement(
        self,
        *,
        correction=1050.15,
        offset=0.0,
        checkpoint_offset=0.0,
        stop=False,
        source="manifest:5v5_bots_solo",
    ):
        # Inara 1502 crosses the 1050s checkpoint on an eight-unit 0403 dash.
        x, z = -57.08269119262695, -21.65460205078125
        first = frame(
            1049.70, 0x03F3, inara_spawn(-64.29747772216797, -18.19817543029785)
        )
        first += frame(
            1049.90,
            0x0403,
            struct.pack(">IffffBx", 1502, 32.00000762939453, x, 0, z, 0),
        )
        px, pz = -62.85451889038086 + checkpoint_offset, -18.889461517333984
        second = frame(1050.0, 0x03F3, inara_spawn(px, pz))
        if stop:
            second += frame(
                1050.05, 0x03FB, struct.pack(">IfffB5x", 1502, px, 0, pz, 0)
            )
        second += frame(correction, 0x042E, struct.pack(">Iff2x", 1502, x + offset, z))
        return checkpoint_metrics(first, second, source)

    def test_dash_after_a_partial_walk_speed_ramp_uses_the_observed_ray_and_ticks(self):
        # Inara C is projected at its first interval mean, +2.2578125.
        # The launch position after 10 walking steps differs by 0.046875u.
        start = frame(519.0, 0x03F3, inara_spawn(-39.961277, -46.46785))
        start += frame(
            519.15,
            0x041C,
            bytes.fromhex("000005deffffffff4010800012010000000000000000"),
        )
        stop = frame(
            519.20,
            0x03FB,
            bytes.fromhex("000005dec21fd8593d75be29c239df14000000000000"),
        )
        moves = frame(519.40, 0x03F9, bytes.fromhex("0fc1e809693d75be29c24fb87701"))
        moves += frame(
            519.90,
            0x0403,
            bytes.fromhex("000005de41ffffffc1efad0d3d75be29c24dd0fc0000"),
        )
        landing = bytes.fromhex("000005dec1efad0dc24dd0fc0000")
        px, pz = -35.68718338012695, -48.598636627197266
        for t, x, z, expected in [
            (520.15, px, pz, 0),
            (520.10, px, pz, 1),
            (520.20, px, pz, 1),
            (520.15, px + 0.01, pz, 1),
            # Same distance to the goal, wrong direction.
            (520.15, px, 2 * -51.45408630371094 - pz, 1),
        ]:
            with self.subTest(t=t, x=x, z=z):
                second = frame(520.0, 0x03F3, inara_spawn(x, z, 2.2578125))
                second += frame(t, 0x042E, landing)
                metrics = checkpoint_metrics(start + stop + moves, second)
                self.assertEqual(metrics["corr_042e_gt5u_jumps"], expected)
                if not expected:
                    self.assertEqual(metrics["sample_hero_042e_err1"], [])
        # Same ray, endpoint and timing, but the launch is farther away
        # than the maximum prefix error of a projected walk speed ramp.
        sx, sz = -39.96127700805664, -46.46784973144531
        far_stop = frame(
            519.20,
            0x03FB,
            struct.pack(
                ">IfffB5x", 1502, sx + (sx - px) / 20, 0, sz + (sz - pz) / 20, 0
            ),
        )
        second = frame(520.0, 0x03F3, inara_spawn(px, pz, 2.2578125))
        second += frame(520.15, 0x042E, landing)
        bad_launch = checkpoint_metrics(start + far_stop + moves, second)
        self.assertEqual(bad_launch["corr_042e_gt5u_jumps"], 1)

    def test_stat_updates_do_not_split_a_checkpoint_dash(self):
        # At 1680 s the 20 Hz grid cannot be recovered by subtracting
        # adjacent f32 timestamps. 041C changes walking speed during flight.
        x, z = -55.73550796508789, 3.5204317569732666
        px, pz = -60.93238067626953, 3.6201484203338623
        first = frame(
            1679.7, 0x03F3, inara_spawn(px + (px - x) / 3, pz + (pz - z) / 3)
        )
        first += frame(
            1679.9, 0x0403, bytes.fromhex("000005de420a9bdbc25ef1293d75be2940614ec10000")
        )
        for update in (1680.05, 1680.10):
            second = frame(1680.0, 0x03F3, inara_spawn(px, pz))
            second += frame(
                update, 0x041C, bytes.fromhex("000005deffffffff4010800012010000000000000000")
            )
            for t, expected in ((1680.10, 0), (1680.15, 1)):
                with self.subTest(update=update, t=t):
                    landing = frame(t, 0x042E, struct.pack(">Iff2x", 1502, x, z))
                    metrics = checkpoint_metrics(first, second + landing)
                    self.assertEqual(metrics["corr_042e_gt5u_jumps"], expected)

    def test_checkpoint_keeps_the_explicit_dash_velocity_and_destination(self):
        movement = self.movement()
        self.assertEqual(movement["corr_042e_gt5u_jumps"], 0)
        self.assertEqual(movement["sample_hero_042e_err1"], [])

    def test_bad_or_interrupted_dashes_still_report_the_snap(self):
        for case in [
            {"offset": 0.25},
            {"checkpoint_offset": -0.25},
            {"correction": 1050.10},
            {"correction": 1050.149},
            {"correction": 1050.20},
            {"stop": True},
            {"source": "single-file"},
        ]:
            with self.subTest(**case):
                self.assertEqual(self.movement(**case)["corr_042e_gt5u_jumps"], 1)


class WalkCheckpointTests(unittest.TestCase):
    def test_correction_budget_uses_the_same_pre_step_sample_as_walk_segments(self):
        # A local 210.0 checkpoint precedes that tick. Tony's next 042E at
        # 218.5 is 39.15 units away, inside the 34.2 + 5 budget for 171 ticks.
        spawn = bytearray(hero(397, 1505, 2, 21)[:746])
        spawn[18:30] = bytes.fromhex("42b418bc3d75c28f40486e85")
        spawn[74:86] = bytes.fromhex("4079999a0000000000000000")
        first = frame(200.0, 0x03F3, spawn)
        second = frame(210.0, 0x03F3, spawn)
        second += frame(210.0, 0x03F8, bytes.fromhex("1542619f1441afbeec"))
        second += frame(218.5, 0x03F8, bytes.fromhex("1542426be141afbeec0000000000"))
        correction = frame(
            218.5, 0x042E, bytes.fromhex("000005e1425f295941b0ae300000")
        )
        key = "corr_042e_gt5u_jumps"
        self.assertEqual(checkpoint_metrics(first, second + correction)[key], 0)
        raw = checkpoint_metrics(first, second + correction, "single-file")
        self.assertEqual(raw[key], 1)
        farther = frame(218.5, 0x042E, struct.pack(">Iff2x", 1505, 55.6, 22.09))
        self.assertEqual(checkpoint_metrics(first, second + farther)[key], 1)

    def test_first_step_after_local_snapshot_is_included_once(self):
        spawn = inara_spawn(-0.8762903213500977, -51.938350677490234, 1.0)
        first = frame(749.15, 0x03F3, spawn)
        second = frame(750.0, 0x03F3, spawn)
        second += frame(750.0, 0x03F8, bytes.fromhex("0f4115426ac25ff540"))
        second += frame(750.0, 0x03F9, bytes.fromhex("0f4115426a3d75be29c25ff54001"))
        correction = frame(
            750.45, 0x042E, bytes.fromhex("000005de3fb941a9c25371710000")
        )
        metrics = checkpoint_metrics(first, second + correction)
        self.assertEqual(metrics["walk_segments_evaluated"], 1)
        self.assertEqual(metrics["walk_max_normal_obs_speed"], 5.0)
        raw = checkpoint_metrics(first, second + correction, "single-file")
        self.assertEqual(raw["walk_max_excess_pct"], 11.1)
        too_far = frame(750.45, 0x042E, struct.pack(">Iff2x", 1502, 1.80, -52.86))
        fast = checkpoint_metrics(first, second + too_far)
        self.assertEqual(fast["walk_segments_over_10pct_fast"], 1)

    def test_arrival_at_checkpoint_counts_steps_from_first_move_after_stop(self):
        # Baron walked nine steps from 839.55 through 839.95 at 4.6u/s.
        spawn = bytearray(hero(261, 1509, 2, 23)[:746])
        struct.pack_into(">3f", spawn, 18, -9.52983856, 0, -57.3406944)
        struct.pack_into(">2f", spawn, 74, 3.6, 1.0)
        first = frame(830.0, 0x03F3, spawn)
        first += frame(
            838.60,
            0x03FB,
            bytes.fromhex("000005e5c1187a383d75be29c2655cdf000000000000"),
        )
        for move in [
            frame(839.55, 0x03F9, bytes.fromhex("17c19a09853d75be29c270350501")),
            frame(839.55, 0x03F8, struct.pack(">Bff", 23, -19.254648, -60.051777)),
        ]:
            with self.subTest(move=move):
                struct.pack_into(">3f", spawn, 18, -11.5238056, 0, -57.8965683)
                metrics = checkpoint_metrics(first + move, frame(840.0, 0x03F3, spawn))
                self.assertEqual(metrics["walk_segments_evaluated"], 1)
                self.assertEqual(metrics["walk_max_normal_obs_speed"], 4.6)
                struct.pack_into(">f", spawn, 18, -11.90)
                fast = checkpoint_metrics(first + move, frame(840.0, 0x03F3, spawn))
                self.assertEqual(fast["walk_segments_over_10pct_fast"], 1)


class BlitzLaneArrivalTests(unittest.TestCase):
    @staticmethod
    def check(*, kind="manifest:blitz_bots_solo", slot=75, speed=3.7, owner=0xFFFFFFFF,
              template=288, goal=(19.5, 5.5), landing=188.15, order_time=188.05, extra=b"",
              order=True, route_slot=75, origin_time=188.05, pad=b""):
        # Seed 20261127, chunk 18. Exact 03F8 and 042E values, minimal
        # declaration with the native speed, owner and slot fields.
        spawn = bytearray(122)
        struct.pack_into(">III", spawn, 0, template, 0, 2383)
        struct.pack_into(">f", spawn, 52, speed)
        struct.pack_into(">IB", spawn, 112, owner, slot)
        start = frame(180, 0x03F3, hero(275, 1500, 1, 17)) + frame(180, 0x03F2, spawn)
        turn = frame(187.7, 0x042E, bytes.fromhex("0000094f419c41cb40ac223c"))
        if order:
            turn += frame(order_time, 0x03F8, struct.pack(">Bff", route_slot, *goal) + pad)
        turn += frame(origin_time, 0x042E, bytes.fromhex("0000094f419da95a40a7640e"))
        finish = frame(landing, 0x042E, bytes.fromhex("0000094f419c000040b00000"))
        with TemporaryDirectory() as temp:
            path = Path(temp) / "lane.vgr"
            path.write_bytes(start + turn + extra + finish)
            with patch("verify_wire_contract.resolve_vgr_files", return_value=(kind, [path])):
                return verify_replay(path)["checks"]["minion_corr_042e_no_backjump"]

    def test_ordered_turn_reaches_the_exact_combat_cell_on_the_declared_walk(self):
        for kind in ("manifest:blitz_bots_solo", "manifest:blitz_pvp_pure"):
            with self.subTest(kind=kind):
                self.assertTrue(self.check(kind=kind)["pass"])

    def test_wrong_actor_clock_order_or_speed_still_counts(self):
        reused = bytearray(122)
        struct.pack_into(">III", reused, 0, 287, 0, 2384)
        reused[116] = 75
        for case in (
            dict(order=False), dict(slot=74), dict(route_slot=76), dict(owner=1500),
            dict(goal=(19.501, 5.5)), dict(speed=3.3), dict(speed=float("nan")),
            dict(landing=188.10), dict(landing=188.141), dict(order_time=188.0),
            dict(kind="single-file"), dict(kind="manifest:5v5_bots_solo"),
            dict(template=335), dict(pad=b"\x01"),
            dict(extra=frame(188.1, 0x03F2, reused)),
            dict(extra=frame(188.1, 0x03F8, struct.pack(">Bff", 75, 20., 0.))),
            dict(extra=frame(188.1, 0x03FB, struct.pack(">Ifff", 2383, 19.5, 0., 5.5))),
            dict(extra=frame(188.1, 0x041C, struct.pack(">IIfBBB", 2383, 0, -2., 18, 1, 0))),
        ):
            with self.subTest(**case):
                self.assertIn("1 back-jumps", self.check(**case)["value"])


class WalkPaceTests(unittest.TestCase):
    def test_overlap_uses_strongest_until_each_expiry(self):
        slows = WalkSlows()
        slows.apply(1, 10, 1, 0.75)
        slows.apply(2, 10, 2, 0.25)
        self.assertAlmostEqual(slows.seconds(10, 13, 0), 2)
        self.assertAlmostEqual(slows.seconds(12, 13, 0), 1)
        slows.apply(3, 12, float("nan"), 0.5)
        self.assertAlmostEqual(slows.seconds(12, 13, 0), 1)

    def drift(self, packets, position, *, forced=False, source="manifest:blitz_bots_solo"):
        victim = bytearray(hero(275, 1505, 2, 22))
        caster = bytearray(hero(269, 1500, 1, 17))
        struct.pack_into(">f", victim, 74, 4.)
        struct.pack_into(">f", caster, 50, 1800.)
        move = (frame(11, 0x0403, struct.pack(">Iffff", 1505, 9., 30., 0., 0.))
                if forced else frame(11, 0x03F8, struct.pack(">Bff", 22, 30., 0.)))
        data = (frame(10, 0x03F3, caster) + frame(10, 0x03F3, victim)
                + move + packets + frame(12, 0x042E, struct.pack(">Iff", 1505, position, 0.)))
        result = replay_chunks(data, source=source)
        return len(result["metrics"]["movement"]["sample_hero_042e_err1"])

    def test_named_slow_lifecycle_and_forced_move(self):
        heavy = frame(11, 0x043E, struct.pack(">IIeIH", 1505, 1500, 1., 777, 701))
        self.assertEqual(self.drift(heavy, 0.6), 0)
        self.assertEqual(self.drift(heavy, 4.), 1)
        self.assertEqual(self.drift(heavy, 9., forced=True), 0)
        self.assertEqual(self.drift(heavy, 0.6, source="single-file"), 1)
        self.assertEqual(self.drift(heavy + frame(11, 0x043E, struct.pack(
            ">IIeIH", 1505, 1505, 2., 778, 280)), 2.6), 0)
        for opcode in (0x0445, 0x0446, 0x0441):
            mutation = struct.pack(">II", 1505, 777)
            if opcode == 0x0441:
                mutation += struct.pack(">f", 0.125)
            self.assertEqual(self.drift(heavy + frame(11.5, opcode, mutation), 2.3), 0)
        unrelated = frame(11, 0x043E, struct.pack(">IIeIH", 1505, 1500, 1., 777, 35))
        self.assertEqual(self.drift(unrelated, 0.6), 1)

    def test_caster_stat_changes_determine_slow_strength(self):
        for attribute, layer, value, mode, definition, expected in (
                (4, 0, 350., 1, 810, 1.4), (0, 1, -1000., 0, 701, 2.4),
                (0, 1, 0., 1, 701, 0.6)):
            stat = frame(11, 0x041C, struct.pack(">IIfBBB", 1500, 0xffffffff, value, attribute, layer, mode))
            grant = frame(11, 0x043E, struct.pack(">IIeIH", 1505, 1500, 1., 777, definition))
            self.assertEqual(self.drift(stat + grant, expected), 0)
            self.assertEqual(self.drift(stat + grant, 4.), 1)

    def test_crystal_start_and_explicit_compensation_do_not_stack(self):
        slows = WalkSlows()
        slows.crystal_until = 12.
        self.assertAlmostEqual(slows.seconds(11, 12, -0.6), 1.)
        self.assertAlmostEqual(slows.seconds(11, 12, 0.), 0.4)
        crystal = bytearray(117)
        struct.pack_into(">III", crystal, 0, 296, 0, 2007)
        shot = (frame(11, 0x03F2, crystal)
                + frame(11, 0x0415, struct.pack(">IIB", 2007, 1505, 0)))
        self.assertEqual(self.drift(shot, 1.6), 0)
        self.assertEqual(self.drift(shot, 4.), 1)
        compensated = frame(11, 0x041C, struct.pack(">IIfBBB", 1505, 0xffffffff, -0.6, 18, 2, 0))
        self.assertEqual(self.drift(shot + compensated, 1.6), 0)

    def test_devour_follows_carrier_and_still_flags_wrong_corrections(self):
        carrier = bytearray(hero(396, 1500, 1, 17))
        struct.pack_into(">f", carrier, 74, 4.)
        victim = hero(436, 1505, 2, 22)
        data = (frame(10, 0x03F3, carrier) + frame(10, 0x03F3, victim)
                + frame(11, 0x043E, struct.pack(">IIeIH", 1505, 1500, 3., 777, 848))
                + frame(11, 0x03F8, struct.pack(">Bff", 17, 30., 0.)))
        for x, expected in [(4., 0), (0., 1)]:
            result = replay_chunks(data + frame(12, 0x042E, struct.pack(">Iff", 1505, x, 0.)))
            self.assertEqual(len(result["metrics"]["movement"]["sample_hero_042e_err1"]), expected)


class FoldWalkTests(unittest.TestCase):
    @staticmethod
    def grant(definition, duration, *, source=1501, instance=77, time=11.):
        return frame(time, 0x043E, struct.pack(">IIeIH", 1501, source, duration, instance, definition))

    def prediction(self, packets, *, rank=2, speed=4., template=242, mode="manifest:standard_bots_solo",
                   until=12., dash=False, position=20., before_walk=b""):
        catherine = bytearray(hero(template, 1501, 1, 18))
        struct.pack_into(">f", catherine, HERO_MOVE_SPEED_OFFSET, speed)
        ringo = bytearray(hero(243, 1500, 0, 17))
        struct.pack_into(">I", ringo, HERO_RANKS_OFFSET, rank)
        walk = (frame(11, 0x0403, struct.pack(">Iffff", 1501, 9., 30., 0., 0.))
                if dash else frame(11, 0x03F9, struct.pack(">BfffB", 18, 30., 0., 0., 0)))
        # Face and release carry the same endpoint. It cannot be used as
        # the predicted origin. Deliberately miss to read the measured value.
        data = (frame(10, 0x03F3, ringo) + frame(10, 0x03F3, catherine)
                + before_walk + walk + packets
                + frame(until, 0x03FA, struct.pack(">IIfff", 1501, 1500, position, 0., 0.))
                + frame(until, 0x042E, struct.pack(">Iff", 1501, position, 0.)))
        errors = replay_chunks(data, source=mode)["metrics"]["movement"]["sample_hero_042e_err1"]
        if not errors:
            return None
        self.assertEqual(len(errors), 1)
        return errors[0]["pred"][0]

    def test_fold_homeguard_and_sprints_use_only_the_strongest_live_action(self):
        home = self.grant(253, 5.)
        self.assertEqual(self.prediction(home), 5.84)  # +2.05 fading over five seconds
        self.assertEqual(self.prediction(self.grant(253, 1.)), 4.21)
        for definition, speed in [(278, 6.), (279, 6.), (280, 6.), (281, 7.), (282, 7.)]:
            with self.subTest(definition=definition):
                self.assertEqual(self.prediction(self.grant(definition, 2.)), speed)
        sprint = self.grant(282, 3., instance=78)
        self.assertEqual(self.prediction(home + sprint), 7.)
        self.assertEqual(self.prediction(sprint, dash=True), 9.)
        self.assertEqual(self.prediction(sprint, mode="single-file"), 4.)
        self.assertEqual(self.prediction(sprint, mode="manifest:3v3_pvp_ranked"), 7.)
        self.assertIsNone(self.prediction(sprint, position=7.))
        self.assertEqual(self.prediction(sprint, position=8.01), 7.)

    def test_pursuit_attack_spends_the_stun_only(self):
        pursuit = self.grant(371, 1.5)
        self.assertEqual(self.prediction(pursuit), 6.75)
        self.assertEqual(self.prediction(pursuit, template=275), 4.)
        self.assertEqual(self.prediction(self.grant(371, 1.5, source=1500)), 4.)
        attack = frame(11.1, 0x0415, struct.pack(">IIB", 1501, 1500, 0))
        cancel = frame(11.25, 0x0445, struct.pack(">II", 1501, 77))
        self.assertEqual(self.prediction(pursuit + cancel), 4.69)
        self.assertEqual(self.prediction(pursuit + attack + cancel), 6.75)
        self.assertEqual(self.prediction(pursuit + attack + cancel, until=13.), 12.12)

    def test_achilles_shot_rank_and_remaining_time_on_fold_releases(self):
        # R1 227.20, 503.25, 829.65 and 831.30. The last walk starts
        # 0.20s into the 0.65s remaining at the 830s checkpoint.
        for rank, speed, remaining, elapsed, distance in [
            (2, 4.1, 1.5, 0.80, 2.13),
            (4, 4.6, 1.15, 1.25, 3.37),
            (5, 4.6, 2.5, 1.50, 3.45),
        ]:
            with self.subTest(rank=rank, remaining=remaining):
                slow = self.grant(380, remaining, source=1500)
                self.assertEqual(self.prediction(slow, rank=rank, speed=speed, until=11 + elapsed), distance)
        restored = self.grant(380, 0.65, source=1500, time=10.8)
        stats = frame(12.05, 0x041C, struct.pack(">IIfBBB", 1501, 0xffffffff, 1.5, 18, 1, 0))
        self.assertEqual(self.prediction(stats, before_walk=restored, rank=5, speed=4.6, until=12.1), 4.1)
        self.assertEqual(self.prediction(self.grant(380, 1., source=1500), rank=0), 4.)
        self.assertEqual(self.prediction(self.grant(380, 1.)), 4.)
        slow = self.grant(380, 0.5, source=1500, instance=78)
        self.assertEqual(self.prediction(self.grant(282, 0.5) + slow, rank=5), 3.75)

    def test_r1_knockback_preserves_achilles_deadline_on_resuming_walk(self):
        # dafbeff4. The displacement runs at 15 u/s. On landing at 502s,
        # 1.15s of the original 1.5s slow remains, followed by 0.10s at full speed.
        ringo = bytearray(hero(243, 1500, 0, 17))
        struct.pack_into(">I", ringo, HERO_RANKS_OFFSET, 4)
        catherine = bytearray(hero(242, 1501, 1, 18))
        struct.pack_into(">ff", catherine, HERO_MOVE_SPEED_OFFSET, 4.1, 0.5)
        y = 0.0070697
        walk = (
            frame(500., 0x03F3, ringo) + frame(500., 0x03F3, catherine)
            + frame(500.95, 0x03FB, struct.pack(">Ifff6x", 1501, 9.37019, y, 5.718555))
            + frame(501.20, 0x03F9, struct.pack(">BfffB", 18, 4.116103, y, 5.396218, 0))
            + self.grant(380, 1.5, source=1500, instance=13881, time=501.65)
            + frame(501.70, 0x0403, struct.pack(">IffffBB", 1501, 15., 11.324059, y, 6.253848, 1, 0))
            + frame(502., 0x03F9, struct.pack(">BfffB", 18, 4.500689, y, 5.474768, 0))
        )
        # Check the observed release and the incorrect endpoint predicted
        # without the slow. Neither 03FA may seed its own 042E prediction.
        for x, z, count in [(7.976301, 5.871605, 0), (5.611, 5.602, 1)]:
            release = frame(503.25, 0x03FA, struct.pack(">IIfff2x", 1501, 1500, x, y, z))
            correction = frame(503.25, 0x042E, struct.pack(">Iff", 1501, x, z))
            result = replay_chunks(walk + release + correction, source="manifest:standard_bots_solo")
            errors = result["metrics"]["movement"]["sample_hero_042e_err1"]
            self.assertEqual(len(errors), count)
            if count:
                self.assertEqual(tuple(errors[0]["pred"]), (7.98, 5.87))


class BlitzBoostTests(unittest.TestCase):
    def test_sprint_projection_is_scoped_to_local_blitz_and_ordinary_movement(self):
        spawn = bytearray(hero(260, 1504, 1, 21))
        struct.pack_into(">f", spawn, 74, 4.0)
        sprint = struct.pack(">IIeIH", 1504, 1504, 3.0, 777, 282)
        walk = (0x03F8, struct.pack(">Bff", 21, 30.0, 0.0))
        dash = (0x0403, struct.pack(">Iffff", 1504, 9.0, 30.0, 0.0, 0.0))
        cancel = (0x0445, struct.pack(">II", 1504, 777))
        shorten = (0x0441, struct.pack(">IIf", 1504, 777, 0.25))
        stats = (0x041C, struct.pack(">IIfBBB", 1504, 0, 1.0, 18, 1, 0))
        local = "manifest:blitz_bots_solo"
        for kind, action, modification, position, errors in [
            (local, walk, None, 7, 0),
            (local, walk, cancel, 4.75, 0),
            (local, walk, shorten, 5.5, 0),
            (local, dash, None, 9, 0),
            (local, dash, stats, 9, 0),
            ("single-file", dash, stats, 9, 0),
            ("single-file", walk, None, 7, 1),
            ("manifest:practice", walk, None, 7, 1),
        ]:
            with (
                self.subTest(kind=kind, position=position),
                TemporaryDirectory() as temp,
            ):
                records = [(10, 0x03F3, spawn), (11, 0x043E, sprint), (11, *action)]
                if modification:
                    records.append((11.25, *modification))
                records.append((12, 0x042E, struct.pack(">Iff", 1504, position, 0)))
                path = Path(temp) / "sample.vgr"
                path.write_bytes(
                    b"".join(
                        struct.pack(">fIH", t, len(body) + 2, opcode) + body
                        for t, opcode, body in records
                    )
                )
                with patch(
                    "verify_wire_contract.resolve_vgr_files",
                    return_value=(kind, [path]),
                ):
                    result = verify_replay(path)
                self.assertEqual(
                    len(result["metrics"]["movement"]["sample_hero_042e_err1"]), errors
                )

    def test_match_start_fades_without_resetting_at_the_next_chunk(self):
        boosts = ActionBoosts()
        boosts.apply(101, 254, 15, 20)
        self.assertAlmostEqual(boosts.distance(15, 35), 24.5)
        boosts.apply(101, 254, 30, 20)
        self.assertAlmostEqual(boosts.distance(30, 40), 1.53125)
        self.assertEqual(boosts.distance(35, 40), 0)

    def test_speed_uses_the_maximum_and_stops_at_each_deadline(self):
        boosts = ActionBoosts()
        boosts.apply(101, 254, 15, 20)
        boosts.apply(102, 280, 15, 2)
        self.assertAlmostEqual(boosts.distance(15, 17), 4.655)
        boosts.apply(103, 282, 15, 3)
        self.assertAlmostEqual(boosts.distance(15, 19), 9 + 2.45 * 16.5 / 20)
        boosts.apply(103, 282, 16, 0)
        self.assertAlmostEqual(boosts.distance(16, 17), 2.45 * 18.5 / 20)
        boosts.apply(104, 279, 18, 2)
        # The decaying boost crosses the constant 2.0 speed during this interval.
        crossover = 20 - 40 / 2.45
        self.assertAlmostEqual(
            boosts.distance(18, 20), 4 + 0.5 * (crossover - 3) * (2.45 * 17 / 20 - 2)
        )

    def test_recharge_and_unrelated_buffs_do_not_add_speed(self):
        boosts = ActionBoosts()
        boosts.apply(1, 256, 15, 1.5)
        boosts.apply(2, 21, 15, 10)
        self.assertEqual(boosts.distance(15, 25), 0)

    def test_portal_and_sigil_decay_once_across_a_seek_and_cross_in_flight(self):
        boosts = ActionBoosts()
        boosts.apply(20, 706, 15, 1)
        boosts.apply(21, 713, 15, 2)
        # 2.4 * (1 - t) crosses 1.5 * (1 - t / 2) after 6/11 seconds.
        self.assertAlmostEqual(boosts.distance(15, 18), 1.5 + 0.9 * 3 / 11)
        boosts.apply(21, 713, 16, 1)
        self.assertAlmostEqual(boosts.distance(16, 18), 0.375)
        self.assertEqual(boosts.distance(17, 18), 0)
        boosts.apply(22, 706, 18, 0.5)
        self.assertAlmostEqual(boosts.distance(18, 19), 0.3)
        boosts.apply(22, 706, 18, 0)
        self.assertEqual(boosts.distance(18, 19), 0)


class TurretBarrierTests(unittest.TestCase):
    def test_fold_reflex_block_accounts_for_the_entire_absorbed_shot(self):
        # Fold da793974, chunk 87. Reflex Block 268 and BlockDebuffs 18.
        # The 79.6875 loss predicts 129.4921875 then 179.296875 on Reim.
        packets = [
            (877.6, 0x448, "00009cae"),
            (877.6, 0x44c, "000005df00009caeffffffff000000000000000002"),
            (877.6, 0x43e, "000005df000005df406600001563003d"),
            (877.6, 0x43e, "000005df000005df3e0000001564010c"),
            (877.6, 0x41d, "000005df440aa2e8040001000000"),
            (877.6, 0x43e, "000005df000005df3e00000015650012"),
            (878.65, 0x41d, "000005dfc29f6000040001000000"),
            (879.05, 0x446, "000005df00001564"),
            (879.05, 0x41d, "000005dfc3ed6dd0040001000000"),
        ]
        for change in ("", "item", "source", "duration", "definition", "debit", "timeout",
                       "residual", "duplicate", "expired", "death", "cancel"):
            rows = []
            for j, (t, op, body) in enumerate(packets):
                for name, index, offset in (("item", 1, 7), ("source", 3, 7), ("duration", 3, 8),
                                            ("definition", 5, 15), ("debit", 6, 6), ("timeout", 7, 7),
                                            ("residual", 8, 6)):
                    if (name, index) == (change, j):
                        bad = bytearray.fromhex(body)
                        bad[offset] ^= 1
                        body = bad.hex()
                if j == 6 and change in ("death", "cancel"):
                    rows.append((87, 878., 0x430 if change == "death" else 0x445, bytes.fromhex(packets[7][2])))
                if j == 6 and change == "expired":
                    t = 879.05
                rows.extend([(87, wire.binary32(t), op, bytes.fromhex(body))] * (2 if j == 6 and change == "duplicate" else 1))
            result = wire.fold_reflex_loss(rows, 3, 1503)
            self.assertEqual(result, None if change else (rows[3][1], rows[6][1], 79.6875), change)

    def test_base_turret_needs_barrier_plating_and_benediction_before_cap(self):
        # HF_BaseTurret 300, ff8a37e1 #83706/84116/86328 multipliers.
        # Fold d0f36fff: the first HP payment precedes Guard's effect.
        tower, actor, grace = 2013, 1502, 1504
        for change in ("", "team", "caster", "rank", "cooldown", "handle", "duration", "defense", "cancel",
                       "armor", "shield", "first", "cap", "target", "duplicate", "reset", "death"):
            evidence = wire.TurretEvidence()
            evidence.armor[actor].append((0., 8., 76.37001 + (change == "armor"), 0., 0.))
            evidence.shield_losses[actor].append((1.5, 170.096924 + (change == "shield")))
            burst = [(2.5, 207.305649 + (change == "first")), (3.5, 212.408569 - (change == "cap")),
                     (4.3, 78.168831)]
            shots = [(1.+n, 10 if change == "duplicate" else 10+n,
                      actor + (n == 0 and change == "target")) for n in range(4)]
            hits = [(t, actor, amount) for t, amount in burst]
            for t, _, _ in shots:
                evidence.windups[tower][int(t * 20) - 6] = actor
            for t, _ in burst:
                evidence.weapon_impacts.add((tower, actor, t))
            caster = bytearray(hero(406, grace, 1 + (change == "team"), 21))
            struct.pack_into(">I", caster, 566, 4 + (change == "rank"))
            rows = [(0, 0., 0x3f3, hero(253, actor, 1, 19)),
                    (0, 0., 0x3f3, bytes(caster)),
                    (0, 2.5, 0x415, struct.pack(">IIB", grace + (change == "caster"), 1501, 0)),
                    (0, 2.5, 0x428, struct.pack(">IIfB", grace, 0x2985e68e, 12. + (change == "cooldown"), 1))]
            for n, (target, source, seconds, definition) in enumerate((
                    (grace, grace, 3., 923), (1500, grace, 2., 923),
                    (actor, grace, 2. + (change == "duration"), 923),
                    (1500, 1500, 2., 2), (actor, actor, 2., 2 + (change == "defense")),
                    (grace, grace, 3., 923))):
                rows.append((0, 2.5, 0x43e, struct.pack(">IIeIH", target, source, seconds,
                                                        1 if change == "handle" else n+1, definition)))
            if change == "cancel":
                rows.append((0, 3., 0x445, struct.pack(">II", actor, 3)))
            result = evidence.plated_opener(rows, 369, tower, actor, burst, shots, hits,
                                            [3.] if change == "reset" else [],
                                            [] if change == "death" else [4.3])
            if change:
                self.assertIsNone(result, change)
            else:
                self.assertAlmostEqual(burst[1][1] / result.equivalent_opener, 2.25, places=5)

    def test_middle_turret_requires_plating_shield_and_exact_lethal_balance(self):
        # HF_MiddleTurret 250, ff8a37e1 #83706/84116/86328. Both
        # nonlethal impacts and the remaining HP are independent inputs.
        for change in ("", "armor", "shield", "opener", "ramp", "hp", "death", "reset",
                       "target", "windup", "projectile", "school", "extra"):
            tower, actor = 2014, 1502
            evidence = wire.TurretEvidence()
            evidence.armor[actor].append((0., 5., 58.64 + (change == "armor"), 0., 0.))
            evidence.barrier_at_impact[tower, actor, 2.] = 116.4820938 + (change == "shield")
            burst = [(2., 147.3126526 + (change == "opener")),
                     (3., 192.0622101 - (change == "ramp")), (4., 200.2483673)]
            burst = [(t, wire.binary32(d)) for t, d in burst]
            shots, hits = [], []
            rows = [(0, 0., 0x41d, struct.pack(">If4B", actor, 423.1411362 + (change == "hp"), 0, 1, 1, 0))]
            for n, (t, d) in enumerate(burst):
                shots.append((t-.5, 10 if change == "projectile" else 10+n,
                              actor + (change == "target" and n == 1)))
                hits.append((t, actor, d))
                evidence.windups[tower][int(t * 20) - 16] = actor + (change == "windup")
                if change != "school":
                    evidence.weapon_impacts.add((tower, actor, t))
                rows.append((0, t, 0x41e, struct.pack(">IIfHBB", actor, tower, -d, 5, 3, 0)))
            if change == "extra":
                hits.insert(1, (2.5, actor+1, 50.))
            rows.append((0, 4., 0x430, struct.pack(">II", actor, tower + (change == "death"))))
            peak = evidence.plated_lethal_peak(rows, tower, actor, burst, shots, hits,
                                               [2.75] if change == "reset" else [])
            if change:
                self.assertIsNone(peak, change)
            else:
                self.assertAlmostEqual(peak, 256.0829468, places=4)

    def test_blitz_switch_separates_only_a_larger_next_tick_debit(self):
        shots = [(t, 20+i, 1502 if not i else 1500) for i, t in enumerate((1., 2., 3., 4.))]
        burst = [(2.5, 243.75), (3.5, 337.5), (4.5, 337.5)]
        hits = [(t, 1500, amount) for t, amount in burst]
        evidence = wire.TurretEvidence()
        for actor in (1500, 1502):
            evidence.armor[actor].append((0., 10, 100., 0., 0.))
        evidence.windups[2015] = {14: 1502, 34: 1500, 54: 1500, 74: 1500}
        evidence.weapon_impacts = {(2015, actor, t) for t, actor, _ in hits}

        def opener(losses):
            evidence.shield_losses[1502] = losses
            return evidence.blitz_shield_switch(2015, 1500, burst, shots, hits, [])

        following = wire.binary32(1.55)
        self.assertEqual(opener([(1.5, 150.), (following, 210.)]), 150.)
        for second in (150., 149., math.inf):
            self.assertIsNone(opener([(1.5, 150.), (following, second)]))
        self.assertIsNone(opener([(1.5, 149.), (following, 210.)]))
        self.assertIsNone(opener([(1.5, 150.), (wire.binary32(1.6), 210.)]))
        self.assertIsNone(opener([(1.5, 150.), (following, 210.), (1.75, 1.)]))

    def test_blitz_signed_barrier_switch_requires_all_four_contacts(self):
        for change in ("", "armor", "owner", "delta", "zero", "windup", "duplicate", "target",
                       "early", "opener", "peak", "last", "mode"):
            tower = bytearray(120)
            struct.pack_into(">III", tower, 0, 300, 0, 2102)
            tower[116] = 32
            data = frame(80., 0x3f2, tower)
            for actor, slot in [(1502, 19), (1506, 17)]:
                victim = bytearray(hero(397, actor, 1, slot))
                struct.pack_into(">f", victim, 294, 10.)
                struct.pack_into(">f", victim, 190, 100. + (change == "armor" and actor == 1502))
                data += frame(83., 0x3f3, victim)
            data += frame(83.85, *self.shield(150. if change == "zero" else 320., 1502))
            events = [(84.6 if change == "early" else 85.35, 0x41d,
                       struct.pack(">IfBB", 1506 if change == "owner" else 1502,
                                   -149. if change == "delta" else -150., 4, 0))]
            for j, t in enumerate([84.65, 85.65, 88.15, 91.65]):
                if j or change != "windup":
                    events.append((t-.3, 0x415, struct.pack(">IIB", 2102, 1506 if j else 1502, 0)))
                events.append((t, *self.shot(2368 if change == "duplicate" else 2368+j,
                                             17 if j or change == "target" else 19)))
            for name, t, value in [("opener", 86.35, 243.75), ("peak", 88.85, 337.5), ("last", 92.15, 337.5)]:
                events.append((t, *self.hit(value - (change == name))))
            data += b"".join(frame(*row) for row in sorted(events))
            source = "manifest:standard_bots_solo" if change == "mode" else "manifest:blitz_bots_solo"
            result = replay_chunks(data, source=source)
            self.assertEqual(result["checks"]["turret_damage_ramps_on_heroes"]["pass"], not change, change)

    def test_blitz_return_fire_requires_both_targets_and_the_absorbed_opener(self):
        # f57feffc 59.65..64.35. Turret 300 weapon from units_full,
        # retail ff8a37e1 #83706/84116/86328 for 1, 1.625, 2.25.
        for change in ("", "mode", "tower", "armor", "loss", "target", "duplicate", "windup",
                       "first", "return", "peak", "last", "missing"):
            tower = bytearray(120)
            struct.pack_into(">III", tower, 0, 371 if change == "tower" else 300, 0, 2102)
            tower[116] = 32
            data = frame(55., 0x3f2, tower)
            for actor, slot, armor in ((1506, 17, 128.19), (1502, 19, 75. + (change == "armor"))):
                victim = bytearray(hero(397 if actor == 1506 else 279, actor, 1, slot))
                struct.pack_into(">f", victim, 294, 10.)
                struct.pack_into(">f", victim, 190, armor)
                data += frame(55., 0x3f3, victim)
            events = [(59.90, *self.shield(430., 1502)),
                      (59.95, *self.shield(258.57141 + .01 * (change == "loss"), 1502)),
                      (60.50, *self.shield(0., 1502))]
            for j, slot in enumerate((19, 17, 19, 17, 17)):
                if j != 2 or change != "windup":
                    events.append((59.35 + j, 0x415, struct.pack(">IIB", 2102, 1502 if slot == 19 else 1506, 0)))
                events.append((59.65 + j, *self.shot(2263 if change == "duplicate" else 2263+j,
                                                    17 if j == 2 and change == "target" else slot)))
            for key, t, actor, damage in [
                ("first", 61.35, 1506, 213.637756), ("return", 62.35, 1502, 385.714294),
                ("peak", 63.15, 1506, 295.806122), ("last", 64.35, 1506, 295.806122),
            ]:
                if change != "missing" or key != "return":
                    events.append((t, *self.hit(damage + .01 * (key == change), actor)))
            data += b"".join(frame(*row) for row in sorted(events, key=lambda r: r[0]))
            source = "manifest:standard_bots_solo" if change == "mode" else "manifest:blitz_bots_solo"
            result = replay_chunks(data, source=source)
            self.assertEqual(result["checks"]["turret_damage_ramps_on_heroes"]["pass"], not change, change)
            if not change:
                entry, = result["metrics"]["combat"]["turret_fresh_bursts"]
                self.assertEqual(entry["ratio"], 2.25)

    def test_fold_base_switch_to_armored_grumpjaw_needs_four_measured_contacts(self):
        # HF_BaseTurret weapon 300. Lorelai absorbs the first shot and
        # Grumpjaw takes the other three through Living Armor and Jacket.
        for change in ("", "tower", "victim", "item", "shield", "armor", "windup",
                       "duplicate", "opener", "second", "last", "reset"):
            tower = bytearray(120)
            struct.pack_into(">III", tower, 0, 372 if change == "tower" else 369, 0, 2102)
            tower[116] = 32
            data = frame(110., 0x3f2, tower)
            for a, tpl, slot, defense in [(1505, 409, 16, 209.095825), (1506, 396, 17, 200.)]:
                body = bytearray(hero(245 if change == "victim" else tpl, a, 1, slot))
                struct.pack_into(">f", body, 294, 10.)
                struct.pack_into(">f", body, 190, defense + int(change == "armor" and slot == 17))
                if slot == 17:
                    struct.pack_into(">II", body, 350, 1, 470 if change == "item" else 471)
                data += frame(110., 0x3f3, body)
            rows = [(110.8, *self.shield(585.45453, 1505)),
                    (111.5, *self.shield(488.39725 + int(change == "shield"), 1505))]
            for j in range(4):
                t = 111. + j
                if change != "windup" or j != 1:
                    rows.append((t-.3, 0x415, struct.pack(">IIB", 2102, 1506 if j else 1505, 0)))
                rows.append((t, *self.shot(100 if change == "duplicate" else 100+j, 17 if j else 16)))
                if j:
                    amount = 96.6875 if j == 1 else 133.875
                    if change == ("opener", "second", "last")[j-1]:
                        amount += .01
                    rows.append((t+.5, *self.hit(amount)))
            if change == "reset":
                rows.append((111.8, 0x415, struct.pack(">IIB", 2102, 3100, 0)))
            data += b"".join(frame(*row) for row in sorted(rows, key=lambda r: r[0]))
            result = replay_chunks(data, source="manifest:standard_bots_solo")
            ramp = result["checks"]["turret_damage_ramps_on_heroes"]
            self.assertEqual(ramp["pass"], not change, change)
            if not change:
                self.assertEqual(ramp["value"], "1/1 fresh >=3-hit bursts ramped (min_ratio=2.25x)")

    def test_fold_switch_requires_both_shield_losses_and_each_capped_impact(self):
        # Fold R7. The first two turret shots land on different shields.
        # ff8a37e1 #83706/84116/86328 give 1, 1.625, 2.25 before armor.
        for change in ("", "first", "second", "armor", "expired", "pid", "windup", "target",
                       "early", "reset", "damage", "extra"):
            tower = bytearray(120)
            struct.pack_into(">III", tower, 0, 372, 0, 2102)
            tower[116] = 32
            data = frame(110., 0x3f2, tower)
            for actor, slot, defense in [(1505, 16, 100.), (1506, 17, 200.)]:
                victim = bytearray(hero(245, actor, 1, slot))
                struct.pack_into(">f", victim, 294, 9.)
                struct.pack_into(">f", victim, 190, defense + int(change == "armor" and slot == 16))
                data += frame(110., 0x3f3, victim)
            rows = [(110.9, *self.shield(300., 1505)), (111.9, *self.shield(300.)),
                    (112.8, *self.shield(0.)),
                    (111.5, *self.shield(150. + int(change == "first"), 1505)),
                    (112. if change == "early" else 112.5,
                     *self.shield(0. if change == "expired" else 137.5 + int(change == "second")))]
            for j in range(5):
                t = 111. + j
                if j != 1 or change != "windup":
                    rows.append((t-.3, 0x415, struct.pack(">IIB", 2102, 1506 if j else 1505, 0)))
                rows.append((t, *self.shot(100 if change == "pid" else 100+j,
                                           17 if j or change == "target" else 16)))
                if j >= 2:
                    rows.append((t+.5, *self.hit(225. + int(j == 4 and change == "damage"))))
            if change == "extra":
                rows.extend([(111.6, *self.shield(300., 1505)), (111.7, *self.shield(150., 1505))])
            if change == "reset":
                rows.append((111.8, 0x415, struct.pack(">IIB", 2102, 3100, 0)))
            data += b"".join(frame(*row) for row in sorted(rows, key=lambda r: r[0]))
            result = replay_chunks(data, source="manifest:standard_bots_solo")
            self.assertEqual(result["checks"]["turret_damage_ramps_on_heroes"]["pass"],
                             not change, change)

    def test_rise_stormguard_cap_needs_both_native_amp_layers(self):
        # 2011 -> Catherine in the snipers roster. 1486.2 base HP,
        # excluding 200 item HP, sets a 111.465 Stormguard threshold.
        for change in ("", "base", "absent", "cast", "cancel", "wrong cap", "amp",
                       "layer", "duplicate", "windup", "expired", "extra layer", "weapon"):
            tower = bytearray(120)
            struct.pack_into(">III", tower, 0, 340, 0, 2102)
            tower[116] = 32
            victim = bytearray(hero(242, 1506, 1, 17))
            struct.pack_into(">ff", victim, 46, 1485. if change == "base" else 1486.2, 200.)
            struct.pack_into(">ff", victim, 190, 58.64, 40.)
            struct.pack_into(">f", victim, 294, 6.)
            rows = [(310., 0x3f2, tower), (310., 0x3f3, victim)]
            grant = AralWireTests.grant
            cast = 315. if change == "expired" else 317.6
            if change != "absent":
                rows.extend([(cast, 0x415, struct.pack(">IIB", 1506, 0xffffffff, 1 if change == "cast" else 2)),
                             (cast, 0x43e, grant(1506, 1506, 373, 4., 10))])
            if change == "cancel":
                rows.append((319., 0x445, struct.pack(">II", 1506, 10)))
            if change in ("extra layer", "weapon"):
                stat = 4 if change == "weapon" else 13
                rows.append((319., 0x41c, struct.pack(">IIfBBH", 2102, 0xffffffff, .625, stat, 1, 0)))
            for j, (launch, t) in enumerate([(314.25, 314.95), (318.25, 318.55), (319.25, 319.75)]):
                if change != "windup" or j != 1:
                    rows.append((launch-.2, 0x415, struct.pack(">IIB", 2102, 1506, 0)))
                rows.append((launch, *self.shot(100+j)))
                damage = 120.82158 if not j else (111.475 if change == "wrong cap" else 111.465)
                rows.append((t, 0x41e, AralWireTests.hit(1506, 2102, -damage, 0, 3)))
                if change != "amp" or j != 2:
                    rows.append((t, 0x43e, grant(2102, 2102, 193, 4., 20 if change == "duplicate" else 20+j)))
                if j < 2:
                    for stat in (13, 14):
                        value = .624 if change == "layer" and j == 1 and stat == 14 else .625
                        rows.append((t, 0x41c, struct.pack(">IIfBBH", 2102, 0xffffffff, value, stat, 1, 0)))
            rows.extend([(319.8, 0x42e, struct.pack(">Iff", 1506, 0., 0.))] * 2)
            data = b"".join(frame(*r) for r in sorted(rows, key=lambda r: r[0]))
            result = replay_chunks(data)
            self.assertEqual(result["checks"]["turret_damage_ramps_on_heroes"]["pass"], not change, change)

    def test_fold_three_hits_need_one_live_allied_guard_and_both_exact_ramp_steps(self):
        # Fold fb73eff7, 2005 -> Lance. The retail b98d3255 tower 2005
        # (#18119/18670/18880) reaches 2.25x before GuardOmni mitigation.
        for change in ("", "barrage", "wrong shooter", "projectile", "absent", "enemy", "template", "dead", "dies", "cancel",
                       "duration", "definition", "expired", "second", "third", "windup"):
            tower = bytearray(120)
            struct.pack_into(">III", tower, 0, 369, 0, 2102)
            tower[116] = 32
            lance = bytearray(hero(275, 1506, 2, 17))
            struct.pack_into(">f", lance, 294, 11.)
            struct.pack_into(">ff", lance, 190, 82.28003, 65.)
            grace = hero(258 if change == "template" else 406, 1505, 1 if change == "enemy" else 2, 22)
            events = [(700., 0x3f2, tower), (700., 0x3f3, lance), (700., 0x3f3, grace)]
            events.append((700., 0x3f3, hero(265, 1502, 1, 19)))
            grant = AralWireTests.grant
            cast = 705.25 if change == "expired" else 705.5
            if change != "absent":
                events.extend([
                    (cast, 0x415, struct.pack(">IIB", 1505, 1506, 2)),
                    (cast, 0x43e, grant(1505, 1505, 931, 1.8, 18122)),
                    (cast, 0x43e, grant(1506, 1505, 921 if change == "definition" else 923,
                                        3. if change == "duration" else 1.8, 18123)),
                    (cast, 0x43e, grant(1506, 1506, 2, 1.75, 18124)),
                    (cast, 0x43e, grant(1505, 1505, 923, 1.75, 18125)),
                ])
                if change in ("barrage", "wrong shooter", "projectile"):
                    shot = bytearray.fromhex(
                        "000017f6259fd523c2423de93be7a8f840a58dba3f53f20ebf0f945e3f53f20ebf0f945e00000000006e1313")
                    if change == "wrong shooter":
                        shot[42:] = bytes((22, 22))
                    if change == "projectile":
                        shot[41] += 1
                    events.insert(-2, (cast, 0x40f, shot))
            if change in ("dead", "dies"):
                events.append((705. if change == "dead" else 706.5, 0x430, struct.pack(">II6x", 1505, 2102)))
            if change == "cancel":
                events.append((706.5, 0x445, struct.pack(">II", 1506, 18123)))
            for j, (impact, damage) in enumerate([(704.9, 121.319946), (706.1, 118.286949), (707.1, 163.781937)]):
                if j != 1 or change != "windup":
                    events.append((704.1 + j, 0x415, struct.pack(">IIB", 2102, 1506, 0)))
                events.append((704.4 + j, *self.shot(6114 + j)))
                if (j, change) in ((1, "second"), (2, "third")):
                    damage += .01
                events.append((impact, *self.hit(damage)))
            data = b"".join(frame(*row) for row in sorted(events, key=lambda r: r[0]))
            result = replay_chunks(data, source="manifest:standard_bots_solo")
            self.assertEqual(result["checks"]["turret_damage_ramps_on_heroes"]["pass"],
                             change in ("", "barrage"), change)

    def test_fold_tracer_and_base_turret_share_one_debit_before_switching_to_grace(self):
        # d0f36fff #87910/87982/88017/88018. Independent wire values:
        # 120.43356 from HF_BaseTurret + 33.21365 from Kinetic, then
        # Grace takes 1.625x, 2.25x, 2.25x (ff8a37e1 #83706/84116/86328).
        for change in ("", "map", "tower", "windup", "release", "pid", "target", "reset",
                       "joule", "armor", "pierce", "caster", "profile", "operand", "slot",
                       "arrival", "late", "duplicate", "loss", "expiry", "balance", "power",
                       "prior hit", "prior pid", "prior launch", "guard", "first", "second", "third"):
            tower = bytearray(120)
            struct.pack_into(">III", tower, 0, 371 if change == "tower" else 369, 0, 2102)
            tower[116] = 32
            joule = bytearray(hero(245 if change == "joule" else 253, 1502, 1, 19))
            grace = bytearray(hero(406, 1506, 1, 17))
            kinetic = bytearray(hero(245 if change == "caster" else 420, 1505, 2, 22))
            for body in (joule, grace, kinetic):
                struct.pack_into(">f", body, 294, 10.)
            struct.pack_into(">ff", joule, 190, 94.1, 55. + (change == "armor"))
            struct.pack_into(">ff", grace, 190, 88.190033, 143.181824)
            struct.pack_into(">f", grace, 158, 54.545456 + (change == "power"))
            struct.pack_into(">I", grace, 566, 5)
            struct.pack_into(">f", kinetic, 242, 0. if change == "pierce" else .1)
            tracer = struct.pack(">IIIH3B", 6385, 0x52913acf + (change == "profile"), 0,
                                 143 + (change == "operand"), 22, 22, 17 if change == "slot" else 19)
            arrival = struct.pack(">IfffB", 6385 + (change == "arrival"), 49.9157, .5, 4.91, 1)
            loss = -153.647217 + (change == "loss")
            rows = [(880., 0x3f2, tower), (880., 0x3f3, joule), (880., 0x3f3, grace),
                    (880., 0x3f3, kinetic),
                    (884.9, 0x40d, struct.pack(">I", 6380) + tracer[4:]),
                    (885.45, 0x40d, tracer),
                    (885.55, 0x41e, struct.pack(">IIfHB7x", 1502, 1505, -24.910236 + (change == "prior hit"), 5, 0)),
                    (885.55, 0x410, struct.pack(">I", 6380 + (change == "prior pid")) + arrival[4:]),
                    (885.75, *self.shield(100. if change == "expiry" else 351., 1502)),
                    (886.45, 0x41d, struct.pack(">IfBBB", 1502, loss, 4, int(change == "balance"), 1)),
                    (886.5 if change == "late" else 886.45, 0x410, arrival),
                    (886.5, 0x41d, struct.pack(">IfBBB", 1502, -167.1586, 4, 0, 1))]
            for j in range(4):
                t = 886.25 + j
                if j or change != "windup":
                    rows.append((t-.3, 0x415, struct.pack(">IIB", 2102, 1506 if j else 1502, 0)))
                if j or change != "release":
                    rows.append((t, *self.shot(6388 if change == "pid" else 6388+j,
                                               17 if j or change == "target" else 19)))
            if change == "prior launch":
                rows = [r for r in rows if r[0] != 884.9]
            if change == "reset":
                rows.append((886.7, 0x415, struct.pack(">IIB", 2102, 3001, 0)))
            if change == "duplicate":
                rows.append((886.45, 0x410, arrival))
            if change == "guard":
                rows.append((888., 0x43e, AralWireTests.grant(1506, 1506, 923, 3., 455)))
            for t, value, label in [(887.45, 131.334183, "first"), (888.55, 181.847336, "second"),
                                    (889.95, 181.847336, "third")]:
                rows.append((t, *self.hit(value + (change == label))))
            data = b"".join(frame(*r) for r in sorted(rows, key=lambda r: r[0]))
            source = "manifest:5v5_bots_solo" if change == "map" else "manifest:standard_bots_solo"
            result = replay_chunks(data, source=source)
            self.assertEqual(result["checks"]["turret_damage_ramps_on_heroes"]["pass"], not change, change)
            if not change:
                entry, = result["metrics"]["combat"]["turret_fresh_bursts"]
                self.assertEqual((entry["shielded_opener"], entry["ratio"]), (80.821, 2.25))

    def test_fold_plating_requires_absorbed_opener_two_ramped_hits_and_death(self):
        # Fold +787 d0f36fff 309.30..313.15. HF_OuterTurret has 200 weapon,
        # and retail ff8a37e1 #83706/84116/86328 give the three multipliers.
        for change in ("", "tower", "victim", "armor", "windup", "duplicate", "target",
                       "zero", "loss", "absolute", "first", "second", "death", "late", "mode"):
            tower = bytearray(120)
            struct.pack_into(">III", tower, 0, 370 if change == "tower" else 371, 0, 2102)
            tower[116] = 32
            victim = bytearray(hero(245 if change == "victim" else 253, 1506, 1, 17))
            struct.pack_into(">f", victim, 294, 5.)
            struct.pack_into(">f", victim, 190, 58.65 if change == "armor" else 58.64)
            loss = -126.071609 if change != "loss" else -126.081609
            events = [
                (304., 0x3f2, tower), (304., 0x3f3, victim),
                (305.75, *self.shield(100. if change == "zero" else 231.241058)),
                (309.3, 0x41d, struct.pack(">IfBB4x", 1506, 105.169449 if change == "absolute"
                                            else loss, 4, int(change == "absolute"))),
                (310.7, *self.hit(153.64978 + .01 * (change == "first"))),
                (311.85, *self.hit(212.74585 + .01 * (change == "second"))),
                (313.15, *self.hit(147.26483)),
            ]
            for i, t in enumerate((309., 310., 311.65, 312.65)):
                if i or change != "windup":
                    events.append((t - .3, 0x415, struct.pack(">IIB", 2102, 1506, 0)))
                events.append((t, *self.shot(3688 if change == "duplicate" else 3688 + i,
                                             18 if change == "target" and not i else 17)))
            if change != "death":
                events.append((313.2 if change == "late" else 313.15, 0x430,
                               struct.pack(">II6x", 1506, 2102)))
            data = b"".join(frame(*row) for row in sorted(events, key=lambda r: r[0]))
            source = "manifest:5v5_bots_solo" if change == "mode" else "manifest:standard_bots_solo"
            result = replay_chunks(data, source=source)
            self.assertEqual(result["checks"]["turret_damage_ramps_on_heroes"]["pass"], not change, change)
            if not change:
                entry, = result["metrics"]["combat"]["turret_fresh_bursts"]
                self.assertEqual((entry["shielded_damage"], entry["ratio"]), (126.072, 1.688))

    def test_fold_intervention_requires_both_guard_windows_and_every_turret_hit(self):
        # Fold, 379.95..383.85. The 1.625 and 2.25 shots follow the
        # ff8a37e1 #83706/84116/86328 ramp before mitigation.
        for change in ("", "team", "play", "caster", "duration", "release", "pair", "talent",
                       "cancel", "windup", "duplicate", "damage"):
            tower = bytearray(120)
            struct.pack_into(">III", tower, 0, 370, 0, 2102)
            tower[116] = 32
            victim = bytearray(hero(245, 1506, 1, 17))
            struct.pack_into(">f", victim, 294, 9.)
            struct.pack_into(">f", victim, 190, 64.55)
            data = frame(110., 0x3f2, tower) + frame(110., 0x3f3, victim)
            data += frame(110., 0x3f3, hero(406, 1504, 2 if change == "team" else 1, 19))
            grant = AralWireTests.grant
            release = 113.6 if change == "release" else 113.55
            events = [
                (111.8, 0x415, struct.pack(">IIB", 1504, 1506, 1 if change == "play" else 2)),
                (111.8, 0x43e, grant(1504, 1504, 931, 1.8, 90)),
                (111.8, 0x43e, grant(1506, 1505 if change == "caster" else 1504, 923,
                                    1.75 if change == "duration" else 1.8, 91)),
                (111.8, 0x43e, grant(1506, 1506, 3 if change == "talent" else 2, 1.75, 92)),
                (111.8, 0x43e, grant(1504, 1504, 923, 1.75, 93)),
                (release, 0x43e, grant(1506, 1504, 923, 1.8, 94)),
                (release, 0x43e, grant(1504, 1504, 923, 1.8, 94 if change == "pair" else 95)),
            ]
            if change == "cancel":
                events.append((112., 0x445, struct.pack(">II", 1506, 91)))
            for j, damage in enumerate([100., 97.5, 135., 135.]):
                t = 111. + j
                if j != 2 or change != "windup":
                    events.append((t-.3, 0x415, struct.pack(">IIB", 2102, 1506, 0)))
                events.append((t, *self.shot(100 if change == "duplicate" else 100+j)))
                events.append((t+.5, *self.hit(damage + (j == 2 and change == "damage"))))
            data += b"".join(frame(*row) for row in sorted(events, key=lambda r: r[0]))
            result = replay_chunks(data, source="manifest:standard_bots_solo")
            self.assertEqual(result["checks"]["turret_damage_ramps_on_heroes"]["pass"],
                             not change, change)

    @staticmethod
    def shot(pid, slot=17):
        return 0x040D, struct.pack(">IIIH3B5x", pid, 0x1813FA9A, 0, 113, 32, 32, slot)

    @staticmethod
    def hit(damage, target=1506):
        return 0x041E, struct.pack(">IIfHB7x", target, 2102, -damage, 5, 3)

    @staticmethod
    def shield(value, target=1506):
        return 0x041D, struct.pack(">IfBB4x", target, value, 4, 1)

    def audit(self, rows, passes, *, template=397, armor=0.0):
        tower = bytearray(120)
        struct.pack_into(">III", tower, 0, 339, 0, 2102)
        tower[116] = 32
        victim = bytearray(hero(template, 1506, 1, 17))
        struct.pack_into(">f", victim, 294, 9.0)
        struct.pack_into(">f", victim, 50, 300.0)
        struct.pack_into(">f", victim, 190, armor)
        start = int(min(rows) // 10) * 10
        data = frame(start, 0x03F2, tower)
        data += frame(start, 0x03F3, victim)
        data += frame(start, 0x03F3, hero(925, 1500, 1, 14))
        for t, (opcode, body) in sorted(rows.items()):
            data += frame(t, opcode, body)
        with TemporaryDirectory() as temp:
            path = Path(temp) / "tower.vgr"
            path.write_bytes(data)
            result = verify_replay(path)
        metrics = result["metrics"]["combat"]
        self.assertEqual(
            result["checks"]["turret_damage_ramps_on_heroes"]["pass"], passes
        )
        self.assertEqual(len(metrics["turret_unramped_bursts"]), 0 if passes else 1)
        return metrics

    def test_vanguard_explains_a_delayed_turret_opener_only_during_its_lifetime(self):
        # Rise, 366.20 grant. The first launch hits 1.35s later and
        # leaves 113.3221 shield. The two measured HP hits match 1.625/2.25.
        def rows(*, duration=2.0, source=1506, definition=518, balance=113.3221):
            return {
                366.2: (0x043E, struct.pack(">IIeIH6x", 1506, source, duration, 995, definition)),
                # Same f32 frame as the 043E.
                366.200001: self.shield(176.25),
                367.25: self.shot(5462),
                367.55: self.shield(balance),
                368.2: self.shield(0.0),
                368.25: self.shot(5469),
                368.45: self.hit(102.257843),
                369.25: self.shot(5473),
                369.55: self.hit(141.587784),
                370.25: self.shot(5482),
                370.75: self.hit(137.496933),
            }
        self.audit(rows(), True, template=257)
        for change in (dict(source=1500), dict(definition=519), dict(balance=113.5),
                       dict(duration=1.0)):
            self.audit(rows(**change), False, template=257)
        self.audit({**rows(), 366.5: (0x0445, struct.pack(">II6x", 1506, 995))},
                   False, template=257)

    def test_tower_weapon_gain_during_windup_changes_only_subsequent_shots(self):
        # Rise turret gains ten weapon power while preparing its first launch.
        def rows(*, gain=10, when=784, shooter=2102, victim=1506):
            swing = 0x0415, struct.pack(">IIB5x", shooter, victim, 0)
            upgrade = 0x041C, struct.pack(">IIfBBB7x", 2102, 0xFFFFFFFF, gain, 4, 1, 0)
            return {
                783.85: swing,
                when: upgrade,
                784.05: self.shot(9268),
                784.1: self.shield(537.265686),
                784.55: self.shield(314.867157),
                784.85: swing,
                785.05: self.shot(9282),
                785.25: self.hit(371.1651),
                786.05: self.shot(9296),
                786.35: self.hit(513.920898),
                787.05: self.shot(9311),
                787.35: self.hit(513.920898),
            }
        self.audit(rows(), True, armor=66.368011)
        for change in (dict(gain=9), dict(when=783.8), dict(shooter=2103), dict(victim=1500)):
            self.audit(rows(**change), False, armor=66.368011)
        self.audit(rows(), False, armor=60.0)

    def test_long_barrier_requires_a_live_checkpoint_and_the_next_balance(self):
        # Baron versus the Rise tower at 692.15 s. A 90-second barrier
        # was declared again at 690 s with 55.75 seconds left.
        tower = bytearray(120)
        struct.pack_into(">III", tower, 0, 340, 0, 2008)
        tower[116] = 8
        baron = hero(261, 1509, 2, 23)
        first = frame(680, 0x03F3, baron)

        def checkpoint(dead, embedded):
            actor = bytearray(baron[:746])
            struct.pack_into(">I", actor, 330, int(dead))
            if embedded:
                struct.pack_into(">ff", actor, 338, 242.095535, 242.095535)
            return (
                frame(690, 0x03F2, tower)
                + frame(690, 0x03F3, actor)
                + (b"" if embedded else frame(690, *self.shield(242.095535, 1509)))
            )

        instance = 0x400A14

        def barrier(duration):
            body = struct.pack(">IIeIHH16x", 1509, 1509, duration, instance, 347, 1)
            return frame(690, 0x043F, body)

        shots = b""
        for fired, hit, pid, amount in [
            (692.15, 692.45, 12335, 53.530151),
            (693.15, 693.45, 12340, 306.418762),
            (694.15, 694.65, 12353, 424.272125),
            (697.5, 697.9, 12365, 424.272125),
        ]:
            shots += frame(
                fired,
                0x040D,
                struct.pack(">IIIHBBB5x", pid, 0x1813FA9A, 0, 113, 8, 8, 23),
            )
            if pid == 12335:
                shots += frame(hit, *self.shield(amount, 1509))
            else:
                shots += frame(
                    hit, 0x041E, struct.pack(">IIfHB7x", 1509, 2008, -amount, 5, 3)
                )
        for label, rows, ok in [
            ("active", barrier(55.75), True),
            ("embedded", barrier(55.75), True),
            ("dead", barrier(55.75), False),
            (
                "delta",
                barrier(55.75)
                + frame(691, 0x041D, struct.pack(">IfBB4x", 1509, -0.5, 4, 0)),
                False,
            ),
            ("no grant", b"", False),
            ("expired", barrier(2.0), False),
            (
                "cancelled",
                barrier(55.75)
                + frame(691, 0x0445, struct.pack(">II6x", 1509, instance)),
                False,
            ),
            (
                "balance changed",
                barrier(55.75) + frame(691, *self.shield(242.0, 1509)),
                False,
            ),
        ]:
            with self.subTest(case=label), TemporaryDirectory() as temp:
                paths = [Path(temp) / name for name in ("first.vgr", "second.vgr")]
                paths[0].write_bytes(first)
                updates = shots
                if label == "embedded":
                    updates = shots.replace(
                        frame(692.45, *self.shield(53.530151, 1509)),
                        frame(692.45, 0x041D, struct.pack(">IfBBBB2x", 1509, -188.565384, 4, 0, 1, 0)),
                    )
                    self.assertNotEqual(updates, shots)
                paths[1].write_bytes(checkpoint(label == "dead", label == "embedded") + rows + updates)
                with patch(
                    "verify_wire_contract.resolve_vgr_files",
                    return_value=("manifest:5v5_bots_solo", paths),
                ):
                    result = verify_replay(Path(temp))
                self.assertEqual(
                    result["checks"]["turret_damage_ramps_on_heroes"]["pass"], ok
                )
                if ok:
                    burst = result["metrics"]["combat"]["turret_fresh_bursts"][0]
                    self.assertEqual(burst["shielded_damage"], 188.565)

    def test_cross_hero_absorption_needs_armor_and_all_three_ramped_hits(self):
        # One turret switches from a shielded hero (85 armor) to Grace
        # (140.01 armor, 8% passive and an additional 40% during her guard).
        tower = bytearray(120)
        struct.pack_into(">III", tower, 0, 300, 0, 2102)
        tower[116] = 32

        def spawn(template, actor, slot, level, base, bonus):
            body = bytearray(hero(template, actor, 1, slot))
            struct.pack_into(">f", body, 294, level)
            struct.pack_into(">3f", body, 190, base, bonus, 0)
            return 0x03F3, body

        def level(a):
            return 0x0434, struct.pack(">II6x", a, 1)

        guard = (0x043E, struct.pack(">IIeIH6x", 1506, 1506, 3, 455, 923))
        rows = {
            110: (0x03F2, tower),
            110.01: spawn(406, 1506, 17, 11, 94.1, 40),
            110.02: spawn(266, 1500, 14, 11, 80, 0),
            115: level(1500),
            115.01: level(1506),
            115.90: self.shield(222.18213, 1500),
            115.95: self.shot(1, 14),
            116.25: self.shield(60.01997, 1500),
            116.95: self.shot(2),
            117.45: self.hit(186.86722),
            118.65: guard,
            119.10: self.shot(3),
            119.40: self.hit(146.24390),
            120: spawn(406, 1506, 17, 12, 100.01, 40),
            120.01: spawn(266, 1500, 14, 12, 85, 0),
            120.10: self.shot(4),
            120.60: self.hit(146.24390),
        }
        for label, changes in [
            ("full", {}),
            ("expired", {119.3: (0x0446, struct.pack(">II6x", 1506, 455))}),
            ("altered shield", {116.25: self.shield(60.03, 1500)}),
            ("wrong armor", {120.01: spawn(266, 1500, 14, 12, 84, 0)}),
            ("duplicate projectile", {120.10: self.shot(3)}),
            ("short last hit", {120.60: self.hit(146.21)}),
        ]:
            with self.subTest(label=label), TemporaryDirectory() as temp:
                path = Path(temp) / "fight.vgr"
                path.write_bytes(b"".join(frame(t, *msg) for t, msg in sorted((rows | changes).items())))
                result = verify_replay(path)
                self.assertEqual(result["checks"]["turret_damage_ramps_on_heroes"]["pass"], not changes)

    def test_tick_gap_resets_at_launch_not_impact(self):
        # 4.70 seconds between hits, 5.10 seconds between launches.
        rows = {
            327.3: self.shot(4959),
            328.0: self.hit(260),
            332.4: self.shot(5002),
            332.7: self.hit(127.56825),
            333.4: self.shot(5013),
            334.1: self.hit(260),
        }
        self.audit(rows, True)
        self.audit(rows | {332.4: self.shot(4959)}, False)
        self.audit(rows | {332.4: self.shot(5002, 14)}, False)
        rows[332.3] = rows.pop(332.4)
        self.audit(rows, False)

    def test_combined_tower_and_minion_hit_requires_the_observed_raw_damage_and_defenses(self):
        # Rise: a 45 WP shot and the first turret shot both arrive at 1098.10.
        minion = bytearray(120)
        struct.pack_into(">III", minion, 0, 335, 0, 10001)
        minion[116] = 121

        def release(raw):
            return 0x040D, struct.pack(">IIfH3B5x", 10860, 0x005DD10C, raw, 79, 121, 121, 17)

        def checkpoint(armor):
            body = bytearray(hero(397, 1506, 1, 17))
            struct.pack_into(">6f", body, 190, armor, 20, 0, 60.007, 20, 0)
            struct.pack_into(">f", body, 294, 12)
            return 0x03F3, body

        rows = {
            1097: (0x03F2, minion),
            1097.60: release(45),
            1097.80: self.shot(10861),
            1098.05: self.shield(204.50075),
            1098.10: self.shield(18.69176),
            1098.80: self.shot(10865),
            1099: self.hit(269.51221),
            1099.8: self.shot(10870),
            1100: checkpoint(85),
            1100.30: self.hit(373.17075),
            1101.3: self.shot(10879),
            1102: self.hit(373.17075),
        }
        self.audit(rows, True)
        self.audit({t: row for t, row in rows.items() if t != 1097.60}, False)
        self.audit(rows | {1097.60: release(44.9)}, False)
        self.audit(rows | {1100: checkpoint(86)}, False)
        self.audit(rows | {1098.10: self.shield(18.7)}, False)
        self.audit(rows | {1100.30: self.hit(373.15)}, False)
        self.audit(rows | {1099.95: (0x0434, struct.pack(">II6x", 1506, 1))}, False)

    def test_cap_survives_a_shielded_launch_at_exactly_five_seconds(self):
        # 213402, chunks 71-72. The visible HP impacts are 6.30s apart.
        rows = {
            713.0: self.shot(9745),
            713.5: self.hit(100),
            714.0: self.shot(9753),
            714.5: self.hit(162.5),
            716.45: self.shot(9772),
            717.15: self.hit(225),
            721.45: self.shot(9822),
            721.75: self.shield(335.8333),
            722.15: self.shield(110.8333),
            722.95: self.shot(9836),
            723.45: self.hit(225),
            726.75: self.shot(9859),
            727.25: self.hit(231.25),
            727.75: self.shot(9865),
            728.45: self.hit(231.25),
        }
        metrics = self.audit(rows, True)
        self.assertEqual(metrics["turret_shielded_bursts"][0]["shielded_damage"], 225.0)
        # Relative 041D grants and removals use the same balance as a
        # snapshot. Damage already carried by 041E must be consumed once.
        def delta(value):
            return 0x041D, struct.pack(">IfBBBB2x", 1506, value, 4, 0, 1, 0)

        relative = rows | {721.75: delta(335.8333), 722.15: delta(-225.)}
        self.audit(relative, True)
        self.audit(relative | {722.15: delta(-224.)}, False)
        earlier = {
            710.: delta(100.),
            711.: (0x041E, struct.pack(">IIfHB7x", 1506, 1500, -100., 5, 0)),
        }
        self.audit(earlier | rows | {721.75: delta(335.8333)}, True)
        stale = rows.copy()
        stale[721.5] = stale.pop(721.45)
        for case, altered in [
            ("over five seconds", stale),
            ("unproven cap", {t: v for t, v in rows.items() if t >= 716}),
            ("expired", rows | {722.15: self.shield(0)}),
            ("different damage", rows | {722.15: self.shield(111.8333)}),
            ("reused projectile", rows | {721.45: self.shot(9772)}),
            (
                "non-hero reset",
                rows | {720.0: (0x0415, struct.pack(">IIB", 2102, 6010, 0))},
            ),
        ]:
            with self.subTest(case=case):
                self.audit(altered, False)

    def test_shielded_opener_on_another_hero_must_predict_both_later_hits(self):
        # 213402, chunk 78. A minion also damages Tony's shield at 786.15.
        rows = {
            785.45: self.shot(10360),
            785.7: self.shield(387.946),
            785.95: self.shield(285.2433),
            786.15: self.shield(281.1892),
            787.95: self.shot(10393, 14),
            788.45: self.hit(166.8919, 1500),
            789.45: self.shot(10404, 14),
            789.95: self.hit(231.0811, 1500),
            791.45: self.shot(10413, 14),
            792.15: self.hit(231.0811, 1500),
        }
        metrics = self.audit(rows, True)
        burst = metrics["turret_fresh_bursts"][0]
        self.assertEqual((burst["shielded_target"], burst["ratio"]), (1506, 2.25))
        for case, altered in [
            ("wrong victim", rows | {785.45: self.shot(10360, 14)}),
            ("wrong follow-up", rows | {789.95: self.hit(230.0811, 1500)}),
            (
                "unconfirmed launch",
                rows | {785.45: (0x0415, struct.pack(">IIB", 2102, 1506, 0))},
            ),
            ("missing launch", {t: v for t, v in rows.items() if t != 787.95}),
            ("lost shield data", {t: v for t, v in rows.items() if t != 785.7}),
        ]:
            with self.subTest(case=case):
                self.audit(altered, False)

    def test_tony_first_residual_requires_a_live_grant_and_corresponding_drop(self):
        # 213402 561.55: level 9 and 300 bonus HP give 296 barrier.
        rows = {
            561.55: (
                0x043E,
                bytes.fromhex("000005e2000005e240000040074e035a000000000000"),
            ),
            562.45: self.shot(8511),
            562.65: self.shield(196.0),
            563.45: self.shot(8516),
            563.65: self.hit(162.5),
            564.45: self.shot(8522, 14),
            564.75: self.hit(212.5, 1500),
            566.95: self.shot(8532),
            567.45: self.hit(225),
            568.45: self.shot(8537),
            569.15: self.hit(225),
        }
        burst = self.audit(rows, True)["turret_fresh_bursts"][0]
        self.assertEqual((burst["first_dmg"], burst["ratio"]), (100.0, 2.25))
        # No 1.35x fallback for an earlier launch with no proven absorption.
        self.audit({t: v for t, v in rows.items() if t != 561.55}, False)
        self.audit(rows | {562.65: self.shield(195)}, False)
        level_up = (0x041C, struct.pack(">IIfBBB7x", 1506, 0, 10, 40, 0, 1))
        self.audit(rows | {561.0: level_up}, False)
        for opcode in (0x0441, 0x0445, 0x0446):
            with self.subTest(opcode=opcode):
                self.audit(
                    rows | {562.0: (opcode, struct.pack(">II", 1506, 0x40074E))}, False
                )

    def test_observed_shield_before_launch_requires_fresh_exact_loss(self):
        # 214413, chunk 51. The tower accounts for the first drop, not
        # the additional 79 damage just one tick later.
        rows = {
            517.05: self.shield(266.1212),
            517.3: self.shot(8515),
            518.0: self.shield(102.4848),
            518.05: self.shield(23.4848),
            518.3: self.shot(8521),
            518.6: self.hit(265.9091),
            519.3: self.shot(8534),
            519.5: self.hit(368.1818),
            520.3: self.shot(8544),
            520.6: self.hit(368.1818),
        }
        burst = self.audit(rows, True)["turret_fresh_bursts"][0]
        self.assertEqual((burst["shielded_damage"], burst["ratio"]), (163.636, 2.25))
        stale = rows.copy()
        stale[516.95] = stale.pop(517.05)
        self.audit(stale, False)
        self.audit(rows | {518.0: self.shield(101.4848)}, False)
        self.audit(rows | {517.3: self.shot(8515, 14)}, False)


class ConcurrentContactTests(unittest.TestCase):
    def test_blitz_devils_dust_fourth_blade_overlaps_a_separate_basic(self):
        # fb7a7ff4, chunk 22, records 1759..1909 (one-based).
        # Karas C +3728/+3840, SpeedBlade +4224, Broken Myth +912.
        ray = "34f984c2c00e337d00000000408dbcaebf6440fc3ee7d441bf6440fc3ee7d44142000000"
        first = "c06980ae3f00000040a4eb8101"
        pulse = "000005e0000005ddc366bf9a000a0100000000000000"
        burst = "000005e0000005ddc393dfbe000a0100000000000000"
        rows = [
            (228.45, 0x416, "000005ddc084c6a93be7a8f840ad0ecb02"),
            (228.45, 0x428, "000005dd6eaed3ae423400000100"),
            (228.50, 0x40f, "00000a83" + ray + "00e31212"),
            (228.55, 0x41e, pulse),
            (228.55, 0x410, "00000a83" + first),
            (228.65, 0x40f, "00000a84" + ray + "00e31212"),
            (228.70, 0x41e, pulse),
            (228.70, 0x410, "00000a84" + first),
            (228.85, 0x40f, "00000a85" + ray + "00e31212"),
            (228.90, 0x41e, pulse),
            (228.90, 0x410, "00000a85" + first),
            (229.05, 0x40f, "00000a87" + ray + "00e41212"),
            (229.10, 0x415, "000005dd000005e009"),
            (229.10, 0x40d, "00000a8833a4ce950000000000de1212150000000000"),
            (229.10, 0x41e, burst),
            (229.10, 0x410, "00000a87" + first),
            (229.25, 0x40f, "00000a89" + ray + "00e31212"),
            (229.30, 0x41e, "000005e0000005ddc33dcc7900050100000000000000"),
            (229.35, 0x41e, pulse),
            (229.35, 0x410, "00000a89c0a266f03f00000040bc1a5401"),
        ]
        mutations = {
            "aim": (0, "c084", "4084"), "selector": (0, "cb02", "cb01"),
            "cooldown": (1, "d3ae", "d3af"), "muzzle": (2, "34f9", "34f8"),
            "speed": (5, "4200", "41f0"), "pulse": (6, "bf9a", "af9a"),
            "owner": (8, "1212", "1213"), "victim": (9, "05e0", "05e1"),
            "definition": (11, "00e4", "00e3"), "attack": (12, "e009", "e008"),
            "reused": (13, "0a88", "0a87"), "burst": (14, "dfbe", "dcbe"),
            "ordinary": (14, burst, pulse), "wrong_end": (15, "0a87", "0a88"),
            "basic": (17, "000501", "000500"), "next": (18, pulse, burst),
            "distance": (19, "c0a2", "c0a3"),
        }
        for change in ("", "rank", "item", "power", "shield", "early", "extra", "missing", *mutations):
            caster = bytearray(hero(926, 1501, 2, 18))
            victim = bytearray(hero(275, 1504, 1, 21))
            struct.pack_into(">I", caster, 574, 2 if change == "rank" else 3)
            struct.pack_into(">8I", caster, 350, 7, 457, 526, 465, 490, 495 if change == "item" else 496, 522, 470)
            struct.pack_into(">f", caster, 158, 260. + (change == "power"))
            struct.pack_into(">ff", victim, 202, 75.00599670410156, 100. + (change == "shield"))
            data = frame(220., 0x3f3, caster) + frame(220., 0x3f3, victim)
            for j, (t, op, body) in enumerate(rows):
                if change == "missing" and j == 10:
                    continue
                if change == "early" and j == 11:
                    t -= .05
                if change in mutations and mutations[change][0] == j:
                    body = body.replace(*mutations[change][1:])
                data += frame(t, op, bytes.fromhex(body)) * (2 if change == "extra" and j == 14 else 1)
            result = replay_chunks(data, source="manifest:blitz_bots_solo")
            self.assertEqual(result["checks"]["no_premature_0ms_ranged_bonus"]["pass"], not change, change)

    @staticmethod
    def row(tick, op, body):
        return 0, wire.binary32(tick/20), op, body

    @classmethod
    def hit(cls, tick, victim, source, value, word=10, school=1):
        return cls.row(tick, 0x41e, struct.pack(">IIfHBB", victim, source, value, word, school, 0))

    @classmethod
    def basic(cls, tick, pid, definition, *slots):
        return cls.row(tick, 0x40d, struct.pack(">I8xHBBB", pid, definition, slots[0], *slots))

    def rejects_mutations(self, check, rows, mutations):
        self.assertTrue(check(rows))
        for index, replacement in mutations:
            with self.subTest(index=index, replacement=replacement):
                changed = rows.copy()
                changed[index] = replacement
                self.assertFalse(check(changed))

    def test_warmail_requires_equipped_holder_reverse_payment_and_vamp(self):
        owner = bytearray(hero(243, 1505, 2, 21))
        struct.pack_into(">III", owner, wire.HERO_ITEM_COUNT_OFFSET, 2, 538, 534)
        victim = bytearray(hero(391, 1500, 1, 16))
        struct.pack_into(">f", victim, wire.HERO_BASE_HP_OFFSET, 2000)
        struct.pack_into(">f", victim, wire.HERO_SHIELD_OFFSET, 50)
        rows = [self.row(0, 0x3f3, bytes(owner)), self.row(0, 0x3f3, bytes(victim)),
                self.hit(10, 1505, 1500, -41, 5, 0), self.hit(10, 1500, 1505, -160, 5),
                self.hit(10, 1505, 1505, 92, 5, 0)]
        self.rejects_mutations(lambda rs: wire.blitz_retaliation(rs, 3), rows, [
            (0, self.row(0, 0x3f3, hero(243, 1505, 2, 21))),
            (2, self.hit(10, 1505, 1501, -41, 5, 0)),
            (3, self.hit(10, 1500, 1505, -159, 5)),
            (4, self.hit(10, 1505, 1505, 80, 5, 0)),
            (4, self.hit(11, 1505, 1505, 92, 5, 0))])

        self.assertFalse(wire.blitz_retaliation(rows + rows[2:], 6))

    def test_fold_pool_requires_live_arm_rank_and_independent_pulse(self):
        caster = bytearray(hero(409, 1505, 2, 22))
        struct.pack_into(">I", caster, wire.HERO_RANKS_OFFSET, 4)
        child = bytearray(wire.ENTITY_SLOT_OFFSET+1)
        struct.pack_into(">III", child, 0, 410, 0, 40050)
        struct.pack_into(">I", child, wire.ENTITY_OWNER_OFFSET, 1505)
        rows = [self.row(0, 0x3f3, bytes(caster)), self.row(4, 0x416, struct.pack(">I13x", 1505)),
                self.row(4, 0x3f2, bytes(child)),
                self.row(4, 0x43e, struct.pack(">IIHIH", 40050, 40050, 0x4066, 91, 61)),
                self.row(4, 0x43e, struct.pack(">IIHIH", 40050, 1505, 0x3a66, 92, 949)),
                self.row(20, 0x43e, struct.pack(">IIHIH", 40050, 1505, 0x4800, 93, 950)),
                self.hit(70, 5626, 1505, -87.5), self.basic(90, 100, 127, 22, 56),
                self.hit(90, 5632, 1505, -87.5)]

        def check(rs):
            fields = wire.FieldContacts({1505: 409, 5626: 287, 5632: 289})
            for i in range(len(rs)-1):
                fields.observe(rs, i)
            return fields.fold_pool_tick(rs, len(rs)-1)

        self.rejects_mutations(check, rows, [
            (0, self.row(0, 0x3f3, hero(409, 1505, 2, 22))),
            (5, self.row(21, 0x43e, rows[5][3])),
            (6, self.hit(70, 5632, 1505, -87.5)),
            (7, self.basic(90, 100, 126, 22, 56)),
            (8, self.hit(91, 5632, 1505, -87.5)),
            (8, self.hit(90, 5632, 1505, -87))])

        rows.insert(7, self.row(80, 0x445, struct.pack(">II", 40050, 93)))
        self.assertFalse(check(rows))

    def test_empowered_bolts_require_both_detonations_splash_and_weapon_hit(self):
        caster = bytearray(hero(276, 1502, 1, 19))
        struct.pack_into(">I", caster, wire.HERO_RANKS_OFFSET, 5)

        def launch(tick, pid, speed=30):
            return self.row(tick, 0x40f, struct.pack(">II8fHBB", pid, 0x3e3270a0,
                                                    5, 0, 3, 1, 0, 1, 0, speed, 99, 19, 19))

        def end(tick, pid, x=6.5):
            return self.row(tick, 0x410, struct.pack(">I3fB", pid, x, .5, 3, 1))

        rows = [self.row(0, 0x3f3, bytes(caster)),
                self.row(9, 0x428, struct.pack(">IIfB", 1502, 0x81077edd, 1.5, 1)),
                self.row(9, 0x41d, struct.pack(">IfBBB", 1502, 300., 2, 1, 1)),
                launch(9, 41), self.hit(10, 3817, 1502, -157.5), self.hit(10, 1505, 1502, -135),
                self.hit(10, 3824, 1502, -225), end(10, 41), launch(29, 42),
                self.basic(30, 43, 95, 19, 56), self.hit(30, 1505, 1502, -135),
                self.hit(30, 3817, 1502, -225), end(30, 42), self.hit(34, 3817, 1502, -4, 5, 0)]
        self.rejects_mutations(lambda rs: wire.fold_empowered_bolt(
            rs, 9, 1502, 3817, -225, wire.binary32(1.7)), rows, [
                (3, launch(9, 41, 29)), (4, self.hit(10, 3817, 1502, -157)),
                (7, end(10, 42)), (8, launch(28, 42)), (8, launch(29, 41)),
                (10, self.hit(30, 1504, 1502, -135)), (12, end(30, 42, 7)),
                (13, self.hit(34, 3817, 1502, -4, 10, 1))])

    def gust(self, template, distance, tick, delay):
        self.actor = 1501
        self.target = 5966 if template == 363 else 1504
        self.template = template
        self.followup = wire.binary32((tick+delay)/20)
        return [self.row(10, 0x416, struct.pack(">I3fB", self.actor, distance, 0, 0, 0)),
                self.row(10, 0x428, struct.pack(">IIfB", self.actor, 0x6caed088, 7.2, 1)),
                self.row(16, 0x40f, struct.pack(">II8fHBB", 121, 0xb3858017, 0, 0, 0, 1, 0, 1, 0, 0, 226, 18, 18))]

    def contact(self, rows):
        evidence = wire.LandingEvidence({self.actor: {"template": 926}}, wire.simulation_tick, 20)
        aral = self.template == 924
        for i, (_, t, op, b) in enumerate(rows):
            if op == 0x416:
                evidence.gust_cast(self.actor, t, b[16], (0, 0), struct.unpack_from(">3f", b, 4),
                                   expected_slow=None if aral else 2.5)
            if op == 0x40f:
                evidence.sweep(self.actor, t, b)
            if op == 0x40d and b[14] == 18:
                fire = i
            if aral and op == 0x41e and b[13] == 10:
                proof = wire.AralEvidence([], {})
                proof.enabled = True
                evidence.hit(self.actor, self.target, t, 10, 1, (20, 0), proof.gust_slow(rows, i))
        return wire.crossing_gust(rows, fire, self.actor, self.target, self.template, -300,
                                  self.followup, evidence)

    def test_gust_dash_needs_both_anchors_and_matching_slow(self):
        rows = self.gust(250, 10, 20, 3)
        rows += [self.row(17, 0x42e, struct.pack(">Iff", 1504, 10, 0)),
                 self.row(20, 0x403, struct.pack(">I4fB", 1504, 18, 3, 0, 0, 1)),
                 self.basic(20, 122, 222, 18, 21),
                 self.row(20, 0x43e, struct.pack(">IIHIH", 1504, 1501, 0x4100, 100, 35)),
                 self.hit(20, 1504, 1501, -300), self.hit(23, 1504, 1501, -150, 5)]
        self.rejects_mutations(self.contact, rows, [
            (2, self.row(15, 0x40f, rows[2][3])),
            (3, self.row(17, 0x42e, struct.pack(">Iff", 1504, 3, 0))),
            (4, self.row(20, 0x403, struct.pack(">I4fB", 1504, 18, 8, 0, 0, 1))),
            (6, self.row(20, 0x43e, struct.pack(">IIHIH", 1504, 1501, 0x4080, 100, 35))),
            (8, self.hit(23, 1504, 1501, -150, 10))])

    def test_gust_jungle_requires_stationary_origin_and_two_timed_payments(self):
        def attack(tick, pid):
            return [self.row(tick, 0x415, struct.pack(">IIB", 1501, 5966, 8)),
                    self.row(tick, 0x42e, struct.pack(">Iff", 1501, 0, 0)),
                    self.basic(tick, pid, 222, 18, 53)]
        cast = self.gust(363, 5, 20, 6)
        rows = (attack(7, 120) + cast[:2] + [self.hit(13, 5966, 1501, -203, 5)]
                + cast[2:] + attack(20, 122)
                + [self.hit(20, 5966, 1501, -300), self.hit(26, 5966, 1501, -203, 5)])
        self.rejects_mutations(self.contact, rows, [
            (1, self.row(7, 0x42e, struct.pack(">Iff", 1501, 1, 0))),
            (3, self.row(10, 0x416, struct.pack(">I3fB", 1501, 2, 0, 0, 0))),
            (5, self.hit(12, 5966, 1501, -203, 5)),
            (9, self.basic(20, 121, 222, 18, 53)),
            (11, self.hit(26, 5966, 1501, -202, 5))])

    def test_gust_reciprocal_face_needs_matching_fix_and_reveal_pair(self):
        rows = self.gust(924, 10, 22, 8)
        rows += [self.basic(22, 122, 222, 18, 21),
                 self.row(22, 0x43e, struct.pack(">IIHIH", 1504, 1501, 0x4100, 80, 1352)),
                 self.row(22, 0x43e, struct.pack(">IIHIH", 1501, 1504, 0x3e00, 81, 62)),
                 self.row(22, 0x43e, struct.pack(">IIHIH", 1504, 1501, 0x3e00, 82, 62)),
                 self.hit(22, 1504, 1501, -300),
                 self.row(23, 0x3fa, struct.pack(">II3f", 1504, 1501, 7, 0, 0)),
                 self.row(23, 0x42e, struct.pack(">Iff", 1504, 7, 0)),
                 self.row(23, 0x415, struct.pack(">IIB", 1504, 1501, 11)),
                 self.row(23, 0x43e, struct.pack(">IIHIH", 1504, 1504, 0x4066, 83, 61)),
                 self.row(23, 0x43e, struct.pack(">IIHIH", 1504, 1504, 0x4066, 84, 66)),
                 self.basic(23, 123, 207, 21, 18), self.hit(30, 1504, 1501, -150, 5)]
        self.rejects_mutations(self.contact, rows, [
            (5, rows[6]), (8, self.row(24, 0x3fa, rows[8][3])),
            (9, self.row(23, 0x42e, struct.pack(">Iff", 1504, 7.1, 0))),
            (13, self.basic(23, 123, 207, 21, 19))])


class RangedBonusTests(unittest.TestCase):
    def test_rise_malice_first_step_needs_a_paid_pair_and_its_own_terminal(self):
        # Rise 587f6ffe, 652.35 s. Rank four, no CP, 45.459 shield.
        for change in ("", "fee", "cooldown", "shield", "direction", "terminal", "destination",
                       "late", "damage", "missing second", "duplicate", "extra impact"):
            victim = bytearray(hero(412, 1508, 1, 18))
            struct.pack_into(">f", victim, 202, 45.459 + int(change == "shield"))
            data = frame(650., 0x3f3, hero(276, 1509, 2, 23)) + frame(650., 0x3f3, victim)
            if change != "destination":
                data += frame(652.25, 0x403, bytes.fromhex("000005e44180000041d882e53d75be29c23204e70000"))
            rows = [
                (652.35, 0x41d, "000005e5c25c0000020001000000"),
                (652.35, 0x416, "000005e541d882e500000000c23204e7010000000000"),
                (652.40, 0x428, "000005e581077edd408000000100"),
                (652.40, 0x40f, "000021d53e3270a041ea33b600000000c2378f2cbf58f52b3f07e327bf58f52b3f07e32741f00000006217170000"),
                (652.45, 0x415, "000005e5000005e40a0000000000"),
                (652.45, 0x40d, "000021d645f6bf5800000000005f1717120000000000"),
                (652.45, 0x41e, "000005e4000005e5c2ce3e60000a0100000000000000"),
                (652.45, 0x410, "000021d541e008383f000000c2345fd9010000000000"),
                (652.60, 0x41e, "000005e4000005e5c30f45d100050000000000000000"),
                (653.40, 0x40f, "000021e63e3270a04202a10600000000c236d609bf58f52f3f07e322bf58f52f3f07e32241f00000006217170000"),
            ]
            for j, (t, op, body) in enumerate(rows):
                if (change, j) in (("fee", 0), ("cooldown", 2), ("missing second", 9)):
                    continue
                if change == "direction" and j == 9:
                    body = body.replace("bf58", "3f58")
                if change == "duplicate" and j == 9:
                    body = body.replace("21e6", "21d5")
                if change == "terminal" and j == 7:
                    body = body.replace("21d5", "21d6")
                if change == "late" and j == 9:
                    t += .05
                if change == "damage" and j == 6:
                    body = body.replace("c2ce", "c2cf")
                data += frame(t, op, bytes.fromhex(body))
                if change == "extra impact" and j == 6:
                    data += frame(t, op, bytes.fromhex(body))
            result = replay_chunks(data)
            self.assertEqual(result["checks"]["no_premature_0ms_ranged_bonus"]["pass"], not change, change)

    def test_fold_gust_kraken_requires_minion_damage_and_swept_contact(self):
        # Fold R7 at 1004.90. Gust hits a tank at 1004.70 and a captured
        # Kraken on pulse four. Neither target receives the hero-only slow.
        for change in ("", "anchor", "power", "item", "debit", "heading", "tank", "tank amount",
                       "target", "correction", "damage", "duplicate", "detonation"):
            caster = bytearray(hero(926, 1501, 2, 18))
            struct.pack_into(">f", caster, 158, 240. + int(change == "power"))
            struct.pack_into(">II", caster, 350, 1, 495 if change == "item" else 496)
            data = frame(1000., 0x3f3, caster)
            for template, actor, slot in [(364 if change != "target" else 289, 5160, 54), (289, 5317, 55)]:
                body = bytearray(120)
                struct.pack_into(">III", body, 0, template, 0, actor)
                body[116] = slot
                data += frame(1000., 0x3f2, body)
            rows = [
                (1004.2, 0x3fb, "000005dd425dc14a3d895bd73d31cd4a000000000000"),
                (1004.2, 0x42e, "000005dd425dc14a3d31cd4a"),
                (1004.2, 0x42e, "000013e74263bd2040868c5a"),
                (1004.2, 0x416, "000005dd423bcd4f3be7a8f8408a3e5a00"),
                (1004.2, 0x428, "000005dd6caed08840e666660100"),
                (1004.5, 0x40f, "000019b4b3858017425dc14a3d895bd73d31cd4abf649f133ee6603dbf649f133ee6603d0000000000e21212"),
                (1004.7, 0x41e, "000014c5000005ddc3ca4ccd000a0100000000000000"),
                (1004.9, 0x415, "000005dd0000142808"),
                (1004.9, 0x40d, "000019b9ec4de3f10000000000de1212360000000000"),
                (1004.9, 0x41e, "00001428000005ddc392aae1000a0100000000000000"),
                (1005.25, 0x42e, "0000142842406ce1406219f7"),
                (1005.30, 0x41e, "00001428000005ddc34b000000050100000000000000"),
            ]
            for j, (t, op, body) in enumerate(rows):
                if (change, j) in (("anchor", 0), ("debit", 4), ("tank", 6)):
                    continue
                if change == "heading" and j == 5:
                    body = body.replace("bf64", "3f64")
                if change == "tank amount" and j == 6:
                    body = body.replace("c3ca", "c3cb")
                if change == "damage" and j == 9:
                    body = body.replace("c392", "c393")
                if change == "correction" and j == 10:
                    body = body.replace("4240", "4250")
                data += frame(t, op, bytes.fromhex(body))
                if j == 9 and change == "duplicate":
                    data += frame(t, op, bytes.fromhex(body))
                if j == 9 and change == "detonation":
                    data += frame(t, 0x410, struct.pack(">I3fB", 6580, 48., 0., 3.5, 1))
            result = replay_chunks(data, source="manifest:standard_bots_solo")
            self.assertEqual(result["checks"]["no_premature_0ms_ranged_bonus"]["pass"], not change, change)

    def test_fold_piercing_gust_requires_both_contacts_and_stationary_origin(self):
        # Fold R7, 1219.10. Compare the piercing wave in 8454884c #5468..5660.
        rows = [
            (1218.45, 0x3fa, "000005dd000005dc4071cefc3be7a8f841b6dd0d0000"),
            (1218.45, 0x42e, "000005dd4071cefc41b6dd0d"),
            (1218.45, 0x415, "000005dd000005dc09"),
            (1218.70, 0x42e, "000005dc3fd58a1341c0a947"),
            (1218.70, 0x416, "000005dd3fd58a133be7a8f841c0a94700"),
            (1218.70, 0x428, "000005dd6caed08840e666660100"),
            (1219., 0x40f, "00001d03b38580174071cefc3be7a8f841b6dd0dbf5d67d53f00834dbf5d67d53f00834d0000000000e21212"),
            (1219.10, 0x415, "000005dd000005dc08"),
            (1219.10, 0x40d, "00001d04ec4de3f10000000000de1212110000000000"),
            (1219.10, 0x43e, "000005dc000005dd410000005bbd0023"),
            (1219.10, 0x43e, "000005de000005dd410000005bbe0023"),
            (1219.10, 0x41e, "000005dc000005ddc3b8dbf5000a0100000000000000"),
            (1219.10, 0x41e, "000005dd000005dd42846a6000050000000000000000"),
            (1219.10, 0x41e, "000005de000005ddc3e7b32f000a0100000000000000"),
            (1219.25, 0x41e, "000005dc000005ddc3183cac00050100000000000000"),
        ]
        for change in (None, 0, 1, 2, 4, 5, 6, 9, 12, 13, "handle", "source", "rank", "victim",
                       "other cast", "wrong debit", "other impact"):
            data = b"".join(frame(0., 0x3f3, hero(tpl, a, team, a - 1483))
                            for tpl, a, team in [(926, 1501, 2), (245, 1500, 1), (249, 1502, 1)])
            for i, (t, op, body) in enumerate(rows):
                if i == change:
                    continue
                if i == 9 and change in ("other cast", "wrong debit", "other impact"):
                    data += frame(t, 0x41e if change == "other impact" else 0x415,
                                  bytes.fromhex("000005df000016b501"))
                    payer = 1501 if change == "wrong debit" else 1503
                    data += frame(t, 0x428, struct.pack(">IIfB", payer, 0xd875fe29, 14.45, 1))
                if i == 10 and change == "handle":
                    body = body.replace("5bbe", "5bbd")
                if i == 10 and change == "rank":
                    body = body.replace("4100", "3f00")
                if i == 13 and change == "source":
                    body = body.replace("05dd", "05de")
                if i == 13 and change == "victim":
                    body = body.replace("05de", "05dd")
                data += frame(t, op, bytes.fromhex(body))
            result = replay_chunks(data, source="manifest:standard_bots_solo")
            self.assertEqual(result["checks"]["no_premature_0ms_ranged_bonus"]["pass"],
                             change in (None, "other cast"), change)

    def test_hero_labels_match_the_native_templates(self):
        for template, name in [
            (244, "Adagio"),
            (255, "Skaarf"),
            (258, "Vox"),
            (259, "Fortress"),
            (260, "Rona"),
            (265, "Skye"),
            (276, "Samuel"),
            (285, "Celeste"),
            (397, "Tony"),
            (446, "San Feng"),
            (926, "Karas"),
        ]:
            with self.subTest(template=template):
                self.assertEqual(HERO_TEMPLATE_NAMES[template], name)
        self.assertNotIn(251, HERO_TEMPLATE_NAMES)

    def check_bonus(self, replay, expected_count):
        with TemporaryDirectory() as temp:
            path = Path(temp) / "sample.vgr"
            path.write_bytes(replay)
            result = verify_replay(path)
        check = result["checks"]["no_premature_0ms_ranged_bonus"]
        self.assertEqual(
            result["metrics"]["combat"]["premature_0ms_ranged_bonus_count"],
            expected_count,
        )
        self.assertEqual(check["pass"], expected_count == 0)

    def test_prior_projectile_flight_threshold(self):
        for flight_ms, expected in [(100, 1), (149.9, 1), (150, 0), (200, 0)]:
            with self.subTest(flight_ms=flight_ms):
                self.check_bonus(ranged_bonus_replay(flight_ms), expected)

    def test_same_frame_bonus_requires_evidence_of_prior_projectile(self):
        self.check_bonus(ranged_bonus_replay(), 1)
        self.check_bonus(ranged_bonus_replay(150, detonation_id=9999), 1)

    def test_fold_interleaved_gust_requires_exact_rank_damage_and_two_distinct_hits(self):
        # Fold R7 +569 at 1042.20. Compare the cast, blade, slow and
        # crystal payment in 8454884c #5470, #5521, #5552 and #5556.
        rows = [
            (1041.55, 0x415, "000005dd000005dc08"),
            (1041.55, 0x42e, "000005ddc20e2f3740813a0d"),
            (1041.55, 0x43e, "000005dd000005dd406600004faa003d000000000000"),
            (1041.55, 0x40d, "00001986ec4de3f10000000000de1212110000000000"),
            (1041.70, 0x416, "000005ddc22378ec3be7a8f8408148e600"),
            (1041.70, 0x428, "000005dd6caed08840e666660100"),
            (1041.75, 0x42e, "000005dcc22378ec408148e6"),
            (1042.00, 0x40f, "00001987b3858017c20e2f373be7a8f840813a0d"
                             "bf7ffffe39b28cccbf7ffffe39b28ccc0000000000e21212"),
            (1042.20, 0x415, "000005dd000005dc09"),
            (1042.20, 0x40d, "0000198833a4ce950000000000de1212110000000000"),
            (1042.20, 0x43e, "000005dc000005dd410000004fb20023"),
            (1042.20, 0x41e, "000005dc000005ddc3bcd1fc000a0100000000000000"),
            (1042.50, 0x41e, "000005dc000005ddc336f0a600050100000000000000"),
        ]
        stop = (1041.7, 0x3fb, "000005ddc20e2f373be7a8f840813a0d000000000000")
        other = (1041.7, 0x415, "000005df000005dc08")
        creep = (1042.2, 0x41e, "00001779000005dec35200e300050000000000000000")
        for change in (None, "stop", "other hit", "missing fix", "wrong shooter", "missing cast",
                       "wrong debit", "missing shot", "extra shot", "late", "wrong slow", "extra hit",
                       "wrong damage", "wrong rank", "wrong shield", "wrong item", "wrong basic",
                       "missing stop", "wrong stop", "moved", "detonation", "mode"):
            caster = bytearray(hero(926, 1501, 2, 18))
            victim = bytearray(hero(279, 1500, 1, 17))
            struct.pack_into(">f", caster, 158, 240.)
            struct.pack_into(">II", caster, 350, 1, 495 if change == "wrong item" else 496)
            struct.pack_into(">I", caster, 566, 4 if change == "wrong rank" else 5)
            struct.pack_into(">ff", victim, 202, 70.45999145507812, 99. if change == "wrong shield" else 100.)
            data = frame(1040., 0x3f3, caster) + frame(1040., 0x3f3, victim)
            events = rows.copy()
            if change in ("stop", "missing stop", "wrong stop"):
                events[:4] = [stop, other]
                if change == "missing stop":
                    del events[0]
                if change == "wrong stop":
                    events[0] = (*stop[:2], stop[2].replace("05dd", "05df"))
            elif change == "other hit":
                events.insert(11, creep)
            elif change == "moved":
                events.insert(4, (1041.65, 0x3f8, "12c09fc19440ab2afa"))
            elif change == "detonation":
                events.append((1042.55, 0x410, "00001987c22378ec3be7a8f8408148e601"))
            for j, (t, op, body) in enumerate(events):
                if (change, j) in (("missing fix", 1), ("missing cast", 4), ("missing shot", 7)):
                    continue
                if j == 7 and change == "late":
                    t += .05
                for mutation, index, old, new in [
                    ("wrong shooter", 2, "05dd", "05de"), ("wrong debit", 5, "d088", "d089"),
                    ("wrong slow", 10, "4100", "4000"), ("wrong damage", 11, "bcd1", "bdd1"),
                    ("wrong basic", 12, "000501", "000500"),
                ]:
                    if (change, j) == (mutation, index):
                        body = body.replace(old, new)
                packet = frame(t, op, bytes.fromhex(body))
                data += packet
                if (change, j) in (("extra shot", 7), ("extra hit", 11)):
                    data += packet
            mode = "5v5_bots_solo" if change == "mode" else "standard_bots_solo"
            result = replay_chunks(data, source="manifest:" + mode)
            self.assertEqual(result["checks"]["no_premature_0ms_ranged_bonus"]["pass"],
                             change in (None, "stop", "other hit"), change)

    def test_fold_rank_four_gust_with_shard_requires_both_payments_and_first_contact(self):
        # Fold R7 +787 #49450..49540. Compare 8454884c #5470..5556,
        # Karas A +1504 and Item_PiercingShard SHIELD_PIERCE +840.
        rows = [
            (488.45, 0x42e, "000005dd41d642ed406c37b3"),
            (488.45, 0x416, "000005dd4189664e3be7a8f84086f9b100"),
            (488.45, 0x428, "000005dd6caed08840e1999a0100"),
            (488.75, 0x40f, "0000108db385801741d642ed3be7a8f8406c37b3"
                            "bf7f9d9a3d605e8fbf7f9d9a3d605e8f0000000000e21212"),
            (488.80, 0x42e, "000005de41b4ca8240862c7e"),
            (488.95, 0x415, "000005dd000005de09"),
            (488.95, 0x40d, "0000108e33a4ce950000000000de1212130000000000"),
            (488.95, 0x43e, "000005de000005dd4080000034720023"),
            (488.95, 0x41e, "00000e8c000005dec351000000050000000000000000"),
            (488.95, 0x41e, "000005de000005ddc3ad3b4c000a0100000000000000"),
            (489.15, 0x41e, "000005de000005ddc331a3a400050100000000000000"),
        ]
        for change in ("", "item", "stack", "rank", "power", "shield", "debit", "direction",
                       "contact", "slow", "damage", "extra", "basic"):
            caster = bytearray(hero(926, 1501, 2, 18))
            victim = bytearray(hero(412, 1502, 1, 19))
            struct.pack_into(">f", caster, 158, 226.363632 + (change == "power"))
            struct.pack_into(">6I", caster, 350, 5 if change == "stack" else 4, 465, 490,
                             511 if change == "item" else 510, 462, 496 if change == "stack" else 0)
            struct.pack_into(">I", caster, 566, 5 if change == "rank" else 4)
            struct.pack_into(">f", victim, 202, 41.822006 + (change == "shield"))
            data = frame(480., 0x3f3, caster) + frame(480., 0x3f3, victim)
            for j, (t, op, body) in enumerate(rows):
                for mutation, index, old, new in [
                    ("debit", 2, "e1999a", "e19999"), ("direction", 3, "bf7f", "3f7f"),
                    ("contact", 4, "41b4", "4180"), ("slow", 7, "4080", "4100"),
                    ("damage", 9, "ad3b", "ad3c"), ("basic", 10, "000501", "000500"),
                ]:
                    if (change, j) == (mutation, index):
                        body = body.replace(old, new)
                data += frame(t, op, bytes.fromhex(body)) * (2 if j == 9 and change == "extra" else 1)
            result = replay_chunks(data, source="manifest:standard_bots_solo")
            self.assertEqual(result["checks"]["no_premature_0ms_ranged_bonus"]["pass"], not change, change)

    def test_fold_gust_needs_the_cast_debit_first_contact_and_matching_slow(self):
        # Fold 7ffb6f76. Gust is already airborne when the basic launches.
        rows = [
            (777.45, 0x42e, "000005dd41a0fbeb40b0310d"),
            (777.45, 0x416, "000005dd411dc69e3be7a8f840b05d9500"),
            (777.45, 0x428, "000005dd6caed08840e666660100"),
            (777.55, 0x42e, "000005dc411dc69e40b05d95"),
            (777.75, 0x40f, "0000146ab385801741a0fbeb3be7a8f840b0310dbf7ffffe3a0adccdbf7ffffe3a0adccd0000000000e21212"),
            (778.15, 0x415, "000005dd000005dc09"),
            (778.15, 0x40d, "0000146c33a4ce950000000000de1212110000000000"),
            (778.15, 0x43e, "000005dc000005dd4100000042fe0023"),
            (778.15, 0x41e, "000005dc000005ddc3bedd5a000a0100000000000000"),
            (778.60, 0x41e, "000005dc000005ddc352a54500050000000000000000"),
        ]
        for change in (None, 0, 1, 2, 3, 4, 7, "extra", "source", "mode"):
            data = frame(0, 0x3f3, hero(926, 1501, 2, 18)) + frame(0, 0x3f3, hero(245, 1500, 1, 17))
            for j, (t, op, body) in enumerate(rows):
                if j == change:
                    continue
                if j == 7 and change == "source":
                    body = body.replace("05dd", "05de")
                data += frame(t, op, bytes.fromhex(body))
                if j == 8 and change == "extra":
                    data += frame(t, op, bytes.fromhex(body))
            mode = "5v5_bots_solo" if change == "mode" else "standard_bots_solo"
            result = replay_chunks(data, source="manifest:" + mode)
            self.assertEqual(result["checks"]["no_premature_0ms_ranged_bonus"]["pass"],
                             change is None, change)

    def test_fold_gust_on_dash_requires_two_debits_contact_and_checkpoint_damage(self):
        # Retail ARAL 8454884c #58382..58462, Karas A rank four.
        # In Fold the victim uses Kensei C between launch and the first pulse.
        rows = [
            (728.7, 0x42e, "000005dd41e58bf640be5f7f"),
            (728.7, 0x416, "000005dd41a672443be7a8f840ca530700"),
            (728.7, 0x428, "000005dd6caed08840de66660100"),
            (729., 0x40f, "0000131fb385801741e58bf63be7a8f840be5f7fbf7fb6a83d41bae3bf7fb6a83d41bae30000000000e21212"),
            (729.05, 0x403, "000005de4180000041f10dc63be7a8f840bc318e0000"),
            (729.05, 0x428, "000005de75496095425c00000100"),
            (729.1, 0x415, "000005dd000005de09"),
            (729.1, 0x40d, "0000132033a4ce950000000000de1212130000000000"),
            (729.1, 0x43e, "000005de000005dd408000003e720023"),
            (729.1, 0x41e, "000005de000005ddc3cfb549000a0100000000000000"),
            (729.2, 0x416, "000005dd41f10dc63be7a8f840bc318e01"),
            (729.25, 0x41e, "000005de000005ddc35dc24000050100000000000000"),
        ]
        for change in ("", "launch", "debit", "dash", "cooldown", "slow", "aim", "rank",
                       "power", "shield", "checkpoint", "duplicate", "victim"):
            caster = bytearray(hero(926, 1501, 2, 18))
            victim = bytearray(hero(412, 1502, 1, 19))
            first = frame(720., 0x3f3, caster) + frame(720., 0x3f3, victim)
            struct.pack_into(">I", caster, 566, 5 if change == "rank" else 4)
            struct.pack_into(">I", victim, 574, 1 if change == "victim" else 2)
            struct.pack_into(">II", caster, 350, 1, 496)
            struct.pack_into(">f", caster, 158, 277. if change == "power" else 276.818176)
            struct.pack_into(">ff", victim, 202, 49.096, 18. if change == "shield" else 17.272728)
            for t, op, body in rows:
                if (op, change) in ((0x40f, "launch"), (0x403, "dash")):
                    continue
                if change == "debit":
                    body = body.replace("425c0000", "42580000")
                if change == "cooldown":
                    body = body.replace("40de6666", "40e66666")
                if change == "slow":
                    body = body.replace("40800000", "41000000")
                if change == "aim" and op == 0x416:
                    body = body.replace("41f10dc6", "41f11dc6")
                first += frame(t, op, bytes.fromhex(body))
                if change == "duplicate" and op == 0x41e and t == 729.1:
                    first += frame(t, op, bytes.fromhex(body))
            second = frame(730., 0x3f3, victim)
            if change != "checkpoint":
                second += frame(730., 0x3f3, caster)
            result = replay_chunks(first, second, source="manifest:standard_bots_solo")
            self.assertEqual(result["checks"]["no_premature_0ms_ranged_bonus"]["pass"],
                             not change, change)

    def test_fold_overdrive_gust_tracks_level_between_checkpoint_and_dash(self):
        # Fold R7 +743. As in 8454884c #5470..5521, #5552..56, Gust pays
        # crystal damage at the slow, independently of the basic projectile.
        # Kensei gains 3.637 shield per level (units_full.json, template 412).
        rows = [
            (815.05, 0x434, "000005de00000001000000000000"),
            (815.45, 0x42e, "000005ddc20cad874071e411"),
            (815.45, 0x416, "000005ddc2333faa3be7a8f840b02cc800"),
            (815.45, 0x428, "000005dd6caed08840e666660100"),
            (815.75, 0x40f, "000014aeb3858017c20cad873be7a8f84071e411bf7bfecd3e346a6bbf7bfecd3e346a6b0000000000e21212"),
            (815.8, 0x403, "000005de41800000c20ba3583be7a8f84083a2700000"),
            (815.8, 0x428, "000005de75496095425c00000100"),
            (815.85, 0x415, "000005dd000005de09"),
            (815.85, 0x40d, "000014af33a4ce950000000000de1212130000000000"),
            (815.85, 0x415, "000005df000005de01"),
            (815.85, 0x428, "000005dfd875fe294174cccd0100"),
            (815.85, 0x43e, "000005de000005dd4100000043050023"),
            (815.85, 0x41e, "000005de000005ddc3ea1ed9000a0100000000000000"),
            (815.95, 0x416, "000005ddc20ba3583be7a8f84083a27001"),
            (815.95, 0x41e, "000005de000005ddc3591bb900050100000000000000"),
        ]
        for change in ("", "level", "second", "shield", "power", "dash", "slow", "debit",
                       "target", "launch", "aim", "duplicate", "damage", "death"):
            with self.subTest(change=change):
                caster = bytearray(hero(926, 1501, 2, 18))
                victim = bytearray(hero(412, 1502, 1, 19))
                struct.pack_into(">I", caster, 566, 5)
                struct.pack_into(">II", caster, 350, 1, 496)
                struct.pack_into(">f", caster, 158, 241. if change == "power" else 240.)
                struct.pack_into(">I", victim, 574, 2)
                struct.pack_into(">f", victim, 294, 9.)
                struct.pack_into(">f", victim, 202, 49.196 if change == "shield" else 49.096)
                data = frame(810., 0x3f3, caster) + frame(810., 0x3f3, victim)
                for j, (t, op, body) in enumerate(rows):
                    if (j, change) in ((0, "level"), (4, "launch"), (6, "dash"), (10, "debit"), (13, "aim")):
                        continue
                    if j == 9 and change == "target":
                        body = body.replace("05de", "05dd")
                    if j == 11 and change == "slow":
                        body = body.replace("4100", "4080")
                    if j == 12 and change == "damage":
                        body = body.replace("c3ea", "c3eb")
                    data += frame(t, op, bytes.fromhex(body))
                    if (j, change) in ((0, "second"), (12, "duplicate")):
                        data += frame(t, op, bytes.fromhex(body))
                    if j == 0 and change == "death":
                        data += frame(t, 0x430, struct.pack(">II", 1502, 1501))
                result = replay_chunks(data, source="manifest:standard_bots_solo")
                self.assertEqual(result["checks"]["no_premature_0ms_ranged_bonus"]["pass"], not change)

    def test_fold_rank_two_gust_requires_its_own_slow_and_debit(self):
        # 7ffb6f76 at 254.45. Compare ARAL 04 #5470, #5521 and #5552..56.
        for mutation in ("", "cooldown", "slow", "launch", "target", "late"):
            rows = [
                (254.25, 0x42e, "000005dcc087ffbe407363aa"),
                (254.45, 0x42e, "000005dd4065ed04402c9ff3"),
                (254.45, 0x416, "000005ddc087ffbe3be7a8f8407363aa00"),
                (254.45, 0x428, "000005dd6caed088413000000100"),
                (254.75, 0x40f, "00000cdab38580174065ed043be7a8f8402c9ff3bf7d7e373e0ef4d7bf7d7e373e0ef4d70000000000e21212"),
                (255.05, 0x415, "000005dd000005dc09"),
                (255.05, 0x40d, "00000cde33a4ce950000000000de1212110000000000"),
                (255.05, 0x43e, "000005dc000005dd3f00000028cc0023"),
                (255.05, 0x41e, "000005dc000005ddc300c083000a0100000000000000"),
                (255.50, 0x41e, "000005dc000005ddc294e78d00050100000000000000"),
            ]
            data = frame(0, 0x3f3, hero(926, 1501, 2, 18)) + frame(0, 0x3f3, hero(245, 1500, 1, 17))
            for t, op, body in rows:
                if op == 0x428 and mutation == "cooldown":
                    body = body.replace("41300000", "40e66666")
                if op == 0x43e and mutation == "slow":
                    body = body.replace("3f00", "4100")
                if op == 0x43e and mutation == "target":
                    body = body.replace("05dc", "05de")
                if op == 0x40f and mutation == "launch":
                    continue
                if op == 0x40f and mutation == "late":
                    t += .05
                data += frame(t, op, bytes.fromhex(body))
            result = replay_chunks(data, source="manifest:standard_bots_solo")
            self.assertEqual(result["checks"]["no_premature_0ms_ranged_bonus"]["pass"],
                             not mutation, mutation)

    def test_wait_for_it_shockwave_needs_the_locator_release_and_silence(self):
        from verify_wire_contract import AralEvidence
        a = AralWireTests
        for change in ("", "shot", "locator", "death", "late", "target", "silence", "reveal"):
            ev = AralEvidence([a.scene], {1504: 258})
            ev.waves[1504] = 4000, 10.
            ev.children[4000] = 1504, 343, 10.
            beam = bytes.fromhex("00000c5717f2cf05c114cbf33d192e1f402c600dbf7a7c283e5367ddbf7a7c283e5367d50000000000781414")
            shot = bytes.fromhex("00000c5a00000000c183504a3fc00000408639270000000000791423")
            grant = bytes.fromhex("00000fa0000005e0bc000000403a02230001c183504a40863927000000000000000000")
            release = a.at_tick(218 + (change == "late"))
            impact = a.at_tick(224)
            rows = [
                (0, 10., 0x40f, beam if change != "shot" else beam[:-1]),
                (0, 10., 0x3f2, a.spawn(343, 1504)),
                (0, 10., 0x43f, grant if change != "locator" else grant[:18]),
                (0, release, 0x40e, shot),
                (0, release, 0x430, struct.pack(">II", 4000 + (change == "death"), 0xffffffff)),
                (0, impact, 0x43e, a.grant(1501 + (change == "target"), 1504,
                                           32 + (change == "silence"), .8, 71)),
                (0, impact, 0x40d, bytes.fromhex("00000c5b17f2cf050000000000731414110000000000")),
                (0, impact, 0x43e, a.grant(1504, 1501, 62, 1.5, 72)),
                (0, impact, 0x43e, a.grant(1501, 1504, 62 + (change == "reveal"), 1.5, 73)),
                (0, impact, 0x41e, a.hit(1501, 1504, -199.5)),
            ]
            ev.shockwave_launch(rows, 3)
            ev.shockwave_hit(rows, 9)
            self.assertEqual(bool(ev.shock_hits), not change, change)

    def test_aral_karas_gust_cannot_excuse_an_extra_basic_bonus(self):
        # 1107a107, 713.35..714.45. Actual directed flight and target fix.
        def replay(skip=None, mutate=None, extra=None, launch=0x040F):
            rows = [
                AralWireTests.scene[1:],
                (0., 0x03F3, hero(926, 1503, 1, 19)),
                (0., 0x03F3, hero(927, 1504, 2, 20)),
                (713.35, 0x0416, bytes.fromhex("000005dfc1e3991c3d192e1f40b11bc0000000000000")),
                (713.35, 0x042E, bytes.fromhex("000005dfc218379340b273170000")),
                (713.35, 0x043E, bytes.fromhex("000005df000005df406600006caa003d000000000000")),
                (713.65, launch, bytes.fromhex(
                    "000010afb3858017c21837933d192e1f40b273173f7fff60bb8f1bbd3f7fff60bb8efd330000000000e213130000")),
                (714., 0x042E, bytes.fromhex("000005e0c1e3991c40b11bc00000")),
                (714.05, 0x0415, bytes.fromhex("000005df000005e0090000000000")),
                (714.05, 0x040D, bytes.fromhex("000010b233a4ce950000000000df1313140000000000")),
                (714.05, 0x043E, bytes.fromhex("000005e0000005df410000006cc20548000000000000")),
                (714.05, 0x043E, bytes.fromhex("000005df000005e03e0000006cc3003e000000000000")),
                (714.05, 0x043E, bytes.fromhex("000005e0000005df3e0000006cc4003e000000000000")),
                (714.05, 0x041E, bytes.fromhex("000005e0000005dfc3fe9e44000a0100000000000000")),
                (714.45, 0x041E, bytes.fromhex("000005e0000005dfc352a54500050100000000000000")),
            ]
            if mutate:
                index, offset = mutate
                t, op, body = rows[index]
                corrupt = bytearray(body)
                corrupt[offset] ^= 1
                rows[index] = t, op, corrupt
            if extra:
                rows.insert(-1, (714.05, *extra))
            return b"".join(frame(*row) for i, row in enumerate(rows) if i != skip)

        self.check_bonus(replay(), 0)
        for index in (0, 3, 4, 5, 6, 7, 10, 11, 12):
            with self.subTest(skip=index):
                self.check_bonus(replay(skip=index), 1)
        for change in ((3, 16), (6, 41), (6, 43), (10, 3), (10, 7), (10, 15),
                       (11, 15), (12, 7), (12, 21), (13, 14), (13, 15)):
            with self.subTest(mutate=change):
                self.check_bonus(replay(mutate=change), 1)
        self.check_bonus(replay(extra=(0x041E, AralWireTests.hit(1504, 1503, -70.))), 1)
        self.check_bonus(replay(launch=0x040E), 1)
        self.check_bonus(replay(extra=(0x0410, struct.pack(">I3fB", 4271, -28., 0., 5., 1))), 1)

    def landing_replay(self, template, records):
        return b"".join(
            frame(t, op, body)
            for t, op, body in [
                (290.0, 0x03F3, hero(template, 1504, 1, 21)),
                (290.0, 0x03F3, hero(259, 1503, 2, 20)),
                *records,
            ]
        )

    @staticmethod
    def homing(pid, definition, target_slot=20):
        return struct.pack(">I8xH3B5x", pid, definition, 21, 21, target_slot)

    @staticmethod
    def damage(amount, word, school):
        return struct.pack(">IIfHB7x", 1503, 1504, amount, word, school)

    def test_magnus_shard_lands_as_the_next_basic_launches(self):
        # Bruisers Rise, 639.95 s: shard 0x2635 flew for 100 ms.
        def replay(template=418, definition=139, slot=20, detonated=0x2635, end=639.95, fired=639.85):
            return self.landing_replay(template, [
                (fired, 0x040D, self.homing(0x2635, definition, slot)),
                (639.95, 0x0415, struct.pack(">IIB", 1504, 1503, 10)),
                (639.95, 0x040D, self.homing(0x2640, 135)),
                (639.95, 0x041E, self.damage(-276.8, 10, 1)),
                (end, 0x0410, struct.pack(">I3fB", detonated, 25.5, 0.5, 5.9, 1)),
                (640.15, 0x041E, self.damage(-54.3, 5, 0)),
            ])

        self.check_bonus(replay(), 0)
        for change in [
            dict(template=255), dict(definition=135), dict(slot=19), dict(detonated=0x2636),
            dict(end=640.0), dict(fired=639.95),
        ]:
            with self.subTest(change=change):
                self.check_bonus(replay(**change), 1)

    def test_samuel_perk_rides_the_previous_basic(self):
        # Late releases Rise, 1342.25 s: 0x3657 lands as 0x365a launches.
        def replay(template=276, prior=True, landed=True, basic_first=True, early=False, slot=20):
            hits = [(1342.25, 0x041E, self.damage(-230.0, 10, 1))]
            if landed:
                hits.insert(0 if basic_first else 1, (1342.25, 0x041E, self.damage(-60.0, 5, 0)))
            return self.landing_replay(template, [
                *([(1341.85, 0x040D, self.homing(0x3657, 95, slot))] if prior else []),
                *([(1342.05, 0x041E, self.damage(-60.0, 5, 0))] if early else []),
                (1342.25, 0x0415, struct.pack(">IIB", 1504, 1503, 10)),
                (1342.25, 0x040D, self.homing(0x365A, 95)),
                *hits,
                (1342.65, 0x041E, self.damage(-60.0, 5, 0)),
            ])

        self.check_bonus(replay(), 0)
        for change in [
            dict(template=255), dict(prior=False), dict(landed=False), dict(basic_first=False),
            dict(early=True), dict(slot=19),
        ]:
            with self.subTest(change=change):
                self.check_bonus(replay(**change), 1)

    def test_last_barrage_projectile_can_find_a_new_target_after_the_channel(self):
        # Solo Rise medium, tick 28660. The last shots have the same
        # origin. Retain the recorded launch ids and the contact bodies.
        ids = [
            0x3785, 0x3786, 0x3789, 0x378b, 0x378d, 0x378f, 0x3791, 0x3795, 0x3796, 0x3798,
            0x379a, 0x379e, 0x37a0, 0x37a2, 0x37a4, 0x37a7, 0x37ab, 0x37ad, 0x37b0, 0x37b2,
            0x37b7, 0x37b8, 0x37b9, 0x37bb, 0x37bd, 0x37be, 0x37c0, 0x37c1, 0x37c2, 0x37c4,
        ]

        def replay(*, omit=None, duplicate=False, extra=False, delay=0, template=265,
                   slot=19, skew=0, moved=False, marker=1506, school=1, instance=0x3f12):
            play = frame(1429.7, 0x0416, bytes.fromhex("000005dd4251f63600000000c0373c48000000000000"))
            shots = bytearray()
            for i, pid in enumerate(ids):
                if i == omit:
                    continue
                body = struct.pack(">I", ids[0] if duplicate and i == 29 else pid) + bytes.fromhex(
                    "259fd523424fa7123d75be29c029d315bf7f89a23d7611febf7f89a23d7611fe00000000006e"
                ) + bytes([slot, slot, 0, 0])
                shots.extend(frame((28594 + 2 * i) / 20 + (skew if i == 5 else 0), 0x040F, body))
                if extra and i == 5:
                    shots.extend(frame(1430.2, 0x040F, body))
            when = 1433 + delay
            return (
                frame(1429, 0x03F3, hero(template, 1501, 1, 19))
                + frame(1429, 0x03F3, hero(397, 1506, 2, 17)) + play + shots
                + frame(when, 0x0415, bytes.fromhex("000005dd000005e20e0000000000"))
                + frame(when, 0x040D, bytes.fromhex("000037c9b1ab298500000000006c1313110000000000"))
                + frame(when, 0x041E, struct.pack(">IIIHB7x", 1506, 1501, 0xc282253f, 10, school))
                + (frame(when, 0x042E, bytes(14)) if moved else b"")
                + frame(when, 0x043E, struct.pack(">IIHIH6x", marker, 1501, 0x3266, instance, 608))
                + frame(when + 0.4, 0x041E, bytes.fromhex("000005e2000005ddc1f5861800050000000000000000"))
            )

        self.check_bonus(replay(), 0)
        for changes in (dict(omit=29), dict(omit=0), dict(omit=4), dict(duplicate=True),
                        dict(extra=True), dict(skew=0.001), dict(delay=0.4), dict(template=266),
                        dict(slot=17), dict(instance=0), dict(marker=1505), dict(school=0), dict(moved=True)):
            with self.subTest(**changes):
                self.check_bonus(replay(**changes), 1)

    def test_forward_barrage_requires_a_matching_earlier_shot_and_impact(self):
        # Same-roster Solo Rise, 444.10s. The barrage crosses the launch
        # tick of a basic attack, which reaches the same hero 150ms later.
        def replay(*, detonation=0xB4D, slot=19, target=1506, ability=0, gap=0.1,
                   native=False, marker_target=1506, duration=0x3266, instance=5170):
            def contact(t, pid, first):
                if native:
                    return frame(t, 0x043E, struct.pack(
                        ">IIHIH6x", 1506 if first else marker_target, 1501,
                        duration, 5169 if first else instance, 608
                    ))
                return frame(t, 0x0410, struct.pack(">I3fB", pid, -7, 0.5, 1.36, 1))

            def shot(t, pid):
                return frame(t, 0x040F, struct.pack(">I36xHBB2x", pid, 110, slot, slot))

            def hit(t, victim, amount, word):
                return frame(
                    t,
                    0x041E,
                    struct.pack(
                        ">IIfHB7x", victim, 1501, amount, word, int(word == 10)
                    ),
                )

            return (
                frame(440, 0x03F3, hero(265, 1501, 1, 19))
                + frame(440, 0x03F3, hero(397, 1506, 2, 17))
                + frame(442.7, 0x0416, struct.pack(">I3fB", 1501, -14, 0, 2, ability))
                + shot(443.9, 0xB4C)
                + shot(444.1 - gap, 0xB4D)
                + hit(444.0, target, -38.57, 10)
                + contact(444.0, 0xB4C, True)
                + frame(444.1, 0x0415, struct.pack(">IIB", 1501, 1506, 13))
                + frame(444.1, 0x040D, struct.pack(">I8xH3B5x", 30370, 108, 19, 19, 17))
                + shot(444.1, 0xB4E)
                + hit(444.1, 1506, -51.42, 10)
                + contact(444.1, detonation, False)
                + hit(444.25, 1506, -69.87, 5)
            )

        self.check_bonus(replay(), 0)
        self.check_bonus(replay(detonation=0xB4E), 1)
        self.check_bonus(replay(slot=17), 1)
        self.check_bonus(replay(target=1500), 1)
        self.check_bonus(replay(ability=1), 1)
        self.check_bonus(replay(gap=0.099), 1)
        self.check_bonus(replay(native=True), 0)
        for change in (dict(marker_target=1505), dict(duration=0x38cc),
                       dict(instance=5169), dict(instance=0), dict(slot=17),
                       dict(ability=1), dict(gap=0.099), dict(target=1500)):
            with self.subTest(change=change):
                self.check_bonus(replay(native=True, **change), 1)



class StatefulInvariantTests(unittest.TestCase):
    ACTOR = 1500
    NO_PARAMETER = 0xFFFFFFFF
    INFINITE = 0xBC00

    def audit(self, *frames, mode=b"*GameMode_Aral_Casual*", height=1.3, strict=False):
        settings = struct.pack(">I28x64s4xB", self.ACTOR, mode, 1)
        with TemporaryDirectory() as directory:
            path = Path(directory) / "synthetic.0.vgr"
            path.write_bytes(b"".join([
                frame(0.0, 0x03E9, bytes(settings)), self.spawn(0.0, height), frame(0.0, 0x0470, b""), *frames,
            ]))
            return verify_replay(path, strict_advisories=strict)["checks"]

    def spawn(self, t, height, barrier=0.0, fortified=0.0, max_barrier=None):
        body = bytearray(hero(257, self.ACTOR, 1, 16))
        struct.pack_into(">fff", body, 18, 1.0, height, 2.0)
        struct.pack_into(">fff", body, 338, barrier, barrier if max_barrier is None else max_barrier, fortified)
        return frame(t, 0x03F3, bytes(body))

    def resource(self, t, value, index=4, mode=0):
        return frame(t, 0x041D, struct.pack(">IfBB4x", self.ACTOR, value, index, mode))

    def grant(self, t, instance, definition=500, bits=INFINITE, actor=ACTOR):
        return frame(t, 0x043E, struct.pack(">IIHIH", actor, actor, bits, instance, definition))

    def cancel(self, t, instance):
        return frame(t, 0x0445, struct.pack(">II", self.ACTOR, instance))

    def death(self, t):
        return frame(t, OP_ACTOR_DEATH, struct.pack(">II", self.ACTOR, 1501))

    def flyout(self, selector, parameter):
        return frame(5.0, 0x0440, struct.pack(">IHI", self.ACTOR, selector, parameter))

    def test_barrier_live_set_mode_1_fails(self):
        name = "barrier_fortified_delta_conservation"
        self.assertFalse(self.audit(self.resource(5.0, 90.0, mode=1))[name]["pass"])
        self.assertTrue(self.audit(self.resource(0.5, 90.0, mode=1))[name]["pass"])
        # Fortified health may be set absolutely.
        self.assertTrue(self.audit(self.resource(5.0, 90.0, index=5, mode=1))[name]["pass"])

    def test_barrier_delta_underflow_fails_and_valid_deltas_pass(self):
        name = "barrier_fortified_delta_conservation"
        hit = frame(6.0, 0x041E, struct.pack(">IIfHBB6x", self.ACTOR, 1501, -30.0, 5, 0, 0))
        # The hit absorbs 30, so only 60 of the 90 points are left to remove.
        self.assertTrue(self.audit(self.resource(5.0, 90.0), hit, self.resource(7.0, -60.0))[name]["pass"])
        self.assertFalse(self.audit(self.resource(5.0, 90.0), hit, self.resource(7.0, -90.0))[name]["pass"])
        self.assertFalse(self.audit(self.resource(5.0, -20.0, index=5))[name]["pass"])

    def test_barrier_before_half_damage_fortification(self):
        name = "barrier_fortified_delta_conservation"
        hit = frame(6.0, 0x041E, struct.pack(">IIfHBB6x", self.ACTOR, 1501, -20.0, 5, 0, 0))
        for barrier, fortified, left, loss in [(0, 40, 30, 10), (8, 40, 34, 6), (8, 3, 0, 9)]:
            with self.subTest(barrier=barrier, fortified=fortified):
                pools = {4: barrier, 5: fortified}
                self.assertEqual(absorb_damage(pools, 20), loss)
                self.assertEqual(pools, {4: 0, 5: left})
                start = self.spawn(5.0, 1.3, barrier, fortified)
                self.assertTrue(self.audit(start, hit, self.resource(7.0, -left, index=5))[name]["pass"])
                self.assertFalse(self.audit(start, hit, self.resource(7.0, -left - 2, index=5))[name]["pass"])

    def test_hero_spawn_fortified_reads_offset_346_not_max_barrier_342(self):
        name = "barrier_fortified_delta_conservation"
        # Offset 338=barrier (0.0), 342=max_barrier (0.0), 346=fortified (61.5).
        checkpoint = self.spawn(10.0, 1.3, barrier=0.0, max_barrier=0.0, fortified=61.5)
        self.assertTrue(self.audit(checkpoint, self.resource(11.0, -61.5, index=5))[name]["pass"])
        self.assertFalse(self.audit(checkpoint, self.resource(11.0, -64.0, index=5))[name]["pass"])

    def test_live_instances_are_global_until_cancel_destroy_or_expiry(self):
        name = "buff_instance_lifecycle_valid"
        first = self.grant(5.0, 7)
        other = self.grant(7.0, 7, actor=1501)
        self.assertFalse(self.audit(first, other)[name]["pass"])
        destroy = frame(6.0, 0x040B, struct.pack(">I", self.ACTOR))
        for end in [self.cancel(6.0, 7), destroy]:
            self.assertTrue(self.audit(first, end, other, strict=True)[name]["pass"])
        short = self.grant(5.0, 7, bits=0x3C00)
        self.assertTrue(self.audit(short, other, strict=True)[name]["pass"])
        extend = frame(5.5, 0x0441, struct.pack(">IIf", self.ACTOR, 7, 10.0))
        self.assertFalse(self.audit(short, extend, other)[name]["pass"])

    def test_explicit_cancel_ends_grant_even_during_opening_grace(self):
        name = "buff_instance_lifecycle_valid"
        ended = self.grant(5.0, 7), self.cancel(6.0, 7)
        for t in (6.0, 20.0):
            self.assertFalse(self.audit(*ended, self.cancel(t, 7), strict=True)[name]["pass"])
        self.assertTrue(self.audit(*ended, self.grant(7.0, 7), self.cancel(8.0, 7), strict=True)[name]["pass"])
        withdraw = self.grant(16.0, 7, definition=25), self.cancel(20.0, 7)
        timeout = frame(20.0, 0x0446, struct.pack(">II", self.ACTOR, 7))
        self.assertTrue(self.audit(*withdraw, timeout, strict=True)[name]["pass"])
        self.assertFalse(self.audit(*withdraw, timeout, timeout, strict=True)[name]["pass"])

    def test_withdraw_timeout_allows_one_same_tick_cancel(self):
        name = "buff_instance_lifecycle_valid"
        grant = self.grant(16.0, 7, definition=25)
        timeout = frame(20.0, 0x0446, struct.pack(">II", self.ACTOR, 7))
        cancel = self.cancel(20.0, 7)
        self.assertTrue(self.audit(grant, timeout, cancel, strict=True)[name]["pass"])
        for tail in [(cancel, cancel), (timeout,), (self.cancel(20.1, 7),)]:
            self.assertFalse(self.audit(grant, timeout, *tail, strict=True)[name]["pass"])
        other = self.grant(16.0, 7, definition=501)
        self.assertFalse(self.audit(other, timeout, cancel, strict=True)[name]["pass"])

    def test_buff_instance_id_out_of_range_and_duplicate_live_fails(self):
        name = "buff_instance_lifecycle_valid"
        self.assertFalse(self.audit(self.grant(5.0, 0))[name]["pass"])
        self.assertFalse(self.audit(self.grant(5.0, 7), self.grant(6.0, 7, definition=501))[name]["pass"])
        self.assertTrue(self.audit(self.grant(5.0, 7), self.cancel(5.5, 7), self.grant(6.0, 7))[name]["pass"])
        # One second in binary16 has expired before the instance is used again.
        self.assertTrue(self.audit(self.grant(5.0, 7, bits=0x3C00), self.grant(7.0, 7, definition=501))[name]["pass"])
        renewed = self.grant(5.0, 7), self.grant(6.0, 7)
        self.assertTrue(self.audit(*renewed)[name]["advisory"])
        self.assertFalse(self.audit(*renewed, strict=True)[name]["pass"])
        # Official IDs are 32-bit counters, so a wide ID alone is valid.
        self.assertIsNone(self.audit(self.grant(5.0, 70_000), strict=True)[name]["advisory"])

    def test_buff_cancel_unknown_instance_fails_and_keyframe_redeclare_passes(self):
        name = "buff_instance_lifecycle_valid"
        self.assertFalse(self.audit(self.cancel(20.0, 9), strict=True)[name]["pass"])
        self.assertTrue(self.audit(self.cancel(5.0, 9), strict=True)[name]["pass"])
        with TemporaryDirectory() as directory:
            for chunk, grant in enumerate((self.grant(5.0, 7), self.grant(10.0, 7))):
                start = 10.0 * chunk
                rows = self.spawn(start, 1.3) + (grant if chunk else b"") + frame(start, 0x0470, b"")
                (Path(directory) / f"match.{chunk}.vgr").write_bytes(rows + (b"" if chunk else grant))
            checks = verify_replay(Path(directory), strict_advisories=True)["checks"]
        self.assertTrue(checks[name]["pass"], checks[name])

    def test_death_releases_only_the_fallen_actors_death_cleared_grants(self):
        name = "buff_instance_lifecycle_valid"
        for death in (self.death(6.0), frame(6.0, OP_ACTOR_DEAD, struct.pack(">I", self.ACTOR))):
            with self.subTest(death=death):
                banner = self.grant(5.0, 7, definition=333)
                for actor in (self.ACTOR, 1501):
                    renewed = self.grant(6.05, 7, definition=333, actor=actor)
                    check = self.audit(banner, death, renewed, mode=b"*GameMode_5v5_SoloBots*", strict=True)[name]
                    self.assertTrue(check["pass"], check)
                for actor, definition in [(self.ACTOR, 61), (1501, 333)]:
                    first = self.grant(5.0, 7, definition=definition, actor=actor)
                    again = self.grant(6.05, 7, definition=definition, actor=actor)
                    check = self.audit(first, death, again, mode=b"*GameMode_5v5_SoloBots*", strict=True)[name]
                    self.assertFalse(check["pass"])
                    self.assertIn("renewed_live=1", check["value"])

    def test_death_allows_same_tick_cancel_but_not_a_later_one(self):
        name = "buff_instance_lifecycle_valid"
        death = self.death(6.0)
        grant = self.grant(5.0, 7, definition=335, bits=0x4900)
        self.assertTrue(self.audit(grant, death, self.cancel(6.0, 7), strict=True)[name]["pass"])
        late = self.audit(grant, death, self.cancel(6.05, 7), strict=True)[name]
        self.assertFalse(late["pass"])
        self.assertIn("orphan_cancels=1", late["value"])

    def test_truncated_actor_death_cannot_release_a_live_instance(self):
        truncated = frame(6.0, OP_ACTOR_DEATH, struct.pack(">I", self.ACTOR))
        check = self.audit(self.grant(5.0, 7, 21), truncated, self.grant(6.05, 7, 21),
                           strict=True)["buff_instance_lifecycle_valid"]
        self.assertFalse(check["pass"])
        self.assertIn("renewed_live=1", check["value"])

    def test_death_clear_ids_match_hero_wire(self):
        import audit_protocol_tables as audit

        tree = audit.Tree(Path(__file__).resolve().parent.parent)
        cleared = audit.parse_cleared_by_death(tree)
        named = {raw: name for name, raw, _ in audit.parse_buff_enum(tree)}
        ids = {raw for raw, name in named.items() if name in cleared}
        # The verifier also knows native definitions the Rust enum does not name.
        self.assertEqual(ids, BUFF_DEFS_CLEARED_BY_DEATH & named.keys())

    def test_same_tick_respawn_grants_survive_pending_death_cleanup(self):
        respawn = frame(6.0, OP_ACTOR_RESPAWN, struct.pack(">Ifff", self.ACTOR, 1., 1.3, 2.))
        for instance in (7, 8):
            with self.subTest(instance=instance):
                # A same-tick cancel also permits reusing the old handle.
                cancel = [self.cancel(6.0, 7)] if instance == 7 else []
                check = self.audit(self.grant(5.0, 7, 21), self.death(6.0), *cancel, respawn,
                                   self.grant(6.0, instance, 21), self.cancel(6.05, instance),
                                   strict=True)["buff_instance_lifecycle_valid"]
                self.assertTrue(check["pass"], check)
                self.assertIn("orphan_cancels=0", check["value"])

    def test_compact_banner_controller_survives_death_until_sale(self):
        banner = frame(5.0, 0x043E, bytes.fromhex("000005dc 000005dc bc00 00001b58 014d"))
        check = self.audit(banner, self.death(6.0), self.cancel(7.0, 7000),
                           strict=True)["buff_instance_lifecycle_valid"]
        self.assertTrue(check["pass"], check)
        self.assertIn("orphan_cancels=0", check["value"])

    def test_travel_controller_crosses_death_but_still_requires_cancel_before_reuse(self):
        # 8454884c #736, #48268, #75391, #82227, #82233. The scene's
        # extended Travel and the compact boot upgrade use actor 1500's 2089.
        scene = frame(5., 0x043F, bytes.fromhex(
            "000005dc 000005dc bc00 00000829 0111 0001 3f800000 00000000 00000000 00000000"
        ))
        compact = bytes.fromhex("000005dc 000005dc bc00 00000829 0111")
        death = frame(6., 0x0430, bytes.fromhex("000005dc 000005df 000000000000"))
        cancel = frame(7., 0x0445, bytes.fromhex("000005dc 00000829 000000000000"))
        upgrade = frame(7., 0x043E, compact)
        name = "buff_instance_lifecycle_valid"
        for grant in (scene, frame(5., 0x043E, compact)):
            with self.subTest(grant=grant):
                check = self.audit(grant, death, cancel, upgrade, strict=True)[name]
                self.assertTrue(check["pass"], check)
                duplicate = self.audit(grant, death, upgrade, strict=True)[name]
                self.assertFalse(duplicate["pass"])
                self.assertIn("renewed_live=1", duplicate["value"])
                extra = self.audit(grant, death, cancel, cancel, strict=True)[name]
                self.assertEqual(extra["orphan_cancels_by_last_definition"], {"273": 1})

    def test_only_the_permanent_aral_self_controller_survives_death(self):
        name = "buff_instance_lifecycle_valid"
        # Other post-death references include #48000 in 8454884c (Lifespring)
        # and #19284..86 in b98d3255 (three vamp controllers).
        for definition in (258, 273, 296, 300, 305, 307, 325, 326, 327, 329, 337):
            with self.subTest(definition=definition):
                self.assertIn(definition, BUFF_DEFS_CLEARED_BY_DEATH)
                controller = self.grant(5., 7000, definition)
                end = self.death(6.), self.cancel(7., 7000)
                good = self.audit(controller, *end, strict=True)[name]
                self.assertTrue(good["pass"], good)
                finite = self.grant(5., 7000, definition, bits=0x4900)
                foreign = frame(5., 0x043E, struct.pack(">IIHIH", self.ACTOR, 1501, self.INFINITE, 7000, definition))
                for grant in (finite, foreign):
                    bad = self.audit(grant, *end, strict=True)[name]
                    self.assertEqual(bad["orphan_cancels_by_last_definition"], {str(definition): 1})
                rise = self.audit(controller, *end, mode=b"*GameMode_5v5_SoloBots*", strict=True)[name]
                self.assertFalse(rise["pass"])
                sim = self.grant(5., 7, definition)
                both = self.audit(controller, sim, *end, self.cancel(7., 7), strict=True)[name]
                self.assertEqual(both["orphan_cancels_by_last_definition"], {str(definition): 1})

    def test_headerless_checkpoint_distinguishes_compact_and_extended_banner(self):
        prefix = struct.pack(">IIHIH", self.ACTOR, self.ACTOR, self.INFINITE, 7000, 333)
        compact = frame(5.0, 0x043E, prefix)
        extended = frame(5.0, 0x043F, prefix + struct.pack(">H16x", 1))
        for grant, orphans in [(compact, 0), (extended, 1)]:
            raw = grant + self.death(6.0) + self.cancel(7.0, 7000)
            check = buff_lifecycle_check([(0, *row) for row in vgr_records(raw)])
            self.assertIn(f"orphan_cancels={orphans}", check["value"])

    def test_headerless_travel_requires_aral_scene_speed_word(self):
        prefix = bytes.fromhex("000005dc 000005dc bc00 00000829 0111")
        for speed, orphans in [(1., 0), (0., 1)]:
            scene = frame(5., 0x043F, prefix + struct.pack(">Hf12x", 1, speed))
            raw = scene + self.death(6.) + self.cancel(7., 2089)
            check = buff_lifecycle_check([(0, *row) for row in vgr_records(raw)])
            self.assertIn(f"orphan_cancels={orphans}", check["value"])

    def test_death_preserves_inventory_controllers_with_shared_definitions(self):
        name = "buff_instance_lifecycle_valid"
        death = self.death(6.0)
        # Sprint Boots, Stormguard Banner and Stormcrown each own one controller.
        for definition, handle in [(274, 7000), (333, 7001), (335, 7002)]:
            with self.subTest(definition=definition):
                controller = self.grant(5.0, handle, definition)
                sim = self.grant(5.0, 7, definition)
                check = self.audit(controller, sim, death, self.grant(6.05, 7, definition),
                                   self.cancel(6.05, handle), strict=True)[name]
                self.assertTrue(check["pass"], check)

    def test_destroy_discards_pending_death_before_actor_reuse(self):
        death = frame(6.0, OP_ACTOR_DEAD, struct.pack(">I", self.ACTOR))
        destroy = frame(6.0, OP_DESTROY_ENTITY, struct.pack(">I", self.ACTOR))
        check = self.audit(self.grant(5.0, 7, 21), death, destroy, self.grant(6.0, 7, 21),
                           self.cancel(6.05, 7), strict=True)["buff_instance_lifecycle_valid"]
        self.assertTrue(check["pass"], check)

    def test_terrain_elevation_collapse_fails_on_aral_and_ignores_flat_blitz(self):
        name = "terrain_elevation_preserved"
        dash = frame(5.0, 0x0403, struct.pack(">IffffH", self.ACTOR, 9.0, 4.0, 0.0, 5.0, 0))
        teleport = [frame(6.0, 0x0409, struct.pack(">IfffB", self.ACTOR, 4.0, 0.0, 5.0, flag)) for flag in (0, 1)]
        self.assertFalse(self.audit(dash)[name]["pass"])
        self.assertFalse(self.audit(teleport[0])[name]["pass"])
        self.assertFalse(self.audit(self.spawn(5.0, 0.0), mode=b"*GameMode_5v5_SoloBots*")[name]["pass"])
        # Official respawn approaches have flag 1 and y=0.
        self.assertTrue(self.audit(teleport[1])[name]["pass"])
        self.assertTrue(self.audit(dash, teleport[0], mode=b"*GameMode_Blitz_3v3*", height=0.0)[name]["pass"])

    def test_zero_height_stop_fails_without_a_later_declaration(self):
        name = "terrain_elevation_preserved"
        stop = frame(5.0, 0x03FB, struct.pack(">IfffB", self.ACTOR, 1.0, 0.0, 2.0, 0))
        self.assertFalse(self.audit(stop)[name]["pass"])
        self.assertFalse(self.audit(stop, mode=b"*GameMode_5v5_SoloBots*")[name]["pass"])
        self.assertTrue(self.audit(stop, mode=b"*GameMode_Blitz_3v3*")[name]["pass"])

    def test_declaration_with_the_elevation_before_the_last_stop_is_reported(self):
        name = "terrain_elevation_preserved"
        stop = frame(5.0, 0x03FB, struct.pack(">IfffB", self.ACTOR, 1.0, 0.037, 2.0, 0))
        self.assertTrue(self.audit(stop, self.spawn(6.0, 1.297))[name]["advisory"])
        self.assertIsNone(self.audit(stop, self.spawn(6.0, 0.037))[name]["advisory"])

    def test_flyout_widths_match_captured_blocked_status(self):
        name = "flyout_0440_status_parameter_valid"
        # lyra_bulwark.tsv, actor 1501 at 73697 ms, with four padding bytes.
        body = bytes.fromhex("000005dd0007ffffffff00000000")
        for size in (0, 6, 9, 10, 11, 12, 13, 14, 15, 18):
            with self.subTest(size=size):
                result = self.audit(frame(5.0, 0x0440, (body + bytes(4))[:size]))[name]
                self.assertEqual(result["pass"], size in (10, 14))
                self.assertIn("1 flyouts", result["value"])

    def test_flyout_0440_status_requires_0xffffffff_parameter(self):
        name = "flyout_0440_status_parameter_valid"
        for selector in (0, 7, 19):
            self.assertTrue(self.audit(self.flyout(selector, self.NO_PARAMETER))[name]["pass"])
            self.assertFalse(self.audit(self.flyout(selector, 0))[name]["pass"])

    def test_flyout_0440_score_and_gameover_allow_numeric_parameter(self):
        frames = [self.flyout(selector, 3) for selector in range(20, 25)]
        self.assertTrue(self.audit(*frames)["flyout_0440_status_parameter_valid"]["pass"])

    def test_flyout_0440_invalid_selector_fails(self):
        check = self.audit(self.flyout(25, self.NO_PARAMETER))["flyout_0440_status_parameter_valid"]
        self.assertFalse(check["pass"])

    def test_vox_c_shockwave_on_basic_attack_launch_is_not_premature_ranged_bonus(self):
        # blitz/5b72ff76: Vox (tpl=258, actor=1503, slot=20) casts C (0x0416 sel=2) at 253.35,
        # fires VoxInitialWave (opd=120) at 253.45 -> detonates at 253.85, then fires
        # VoxShockwave (opd=121) at 254.45 -> detonates at 254.85. At 254.65 the shockwave
        # silences (def=32) and hits Phinn (1500) on the exact tick Vox launches an AA.
        ox, oz = -18.78, -0.50
        dx, dz = -0.9660254, 0.2584472
        ex, ez = ox + 12.0 * dx, oz + 12.0 * dz

        def run(include_silence=True, include_initial=True, shock_opd=121):
            raw = frame(250.0, 0x03F3, hero(279, 1500, 1, 17))
            raw += frame(250.0, 0x03F3, hero(258, 1503, 2, 20))
            raw += frame(253.35, 0x0416, struct.pack(">I3fB5x", 1503, ex, 0.0, ez, 2))
            if include_initial:
                raw += frame(253.45, 0x040F, struct.pack(">II8fHBB2x", 3091, 0x17F2CF05, ox, 0.0, oz, dx, dz, dx, dz, 0.0, 120, 20, 20))
                raw += frame(253.85, 0x0410, struct.pack(">I3fB5x", 3091, ex, 0.0, ez, 1))
            raw += frame(254.45, 0x040F, struct.pack(">II8fHBB2x", 3093, 0x17F2CF05, ox, 0.0, oz, dx, dz, dx, dz, 0.0, shock_opd, 20, 20))
            raw += frame(254.65, 0x0415, struct.pack(">IIB5x", 1503, 1500, 11))
            raw += frame(254.65, 0x040D, struct.pack(">IIIH3B5x", 3095, 0xEBA3F601, 0, 115, 20, 20, 17))
            if include_silence:
                raw += frame(254.65, 0x043E, struct.pack(">IIeIH6x", 1500, 1503, 1.0, 10300, 32))
            raw += frame(254.65, 0x041E, struct.pack(">IIfHB7x", 1500, 1503, -172.41, 0x000A, 1))
            raw += frame(254.85, 0x0410, struct.pack(">I3fB5x", 3093, ex, 0.0, ez, 1))
            raw += frame(255.05, 0x041E, struct.pack(">IIfHB7x", 1500, 1503, -80.64, 0x0005, 0))
            return replay_chunks(raw)["checks"]["no_premature_0ms_ranged_bonus"]["pass"]

        self.assertTrue(run())
        self.assertFalse(run(include_silence=False))
        self.assertFalse(run(include_initial=False))
        self.assertFalse(run(shock_opd=122))

    def test_kestrel_adrenaline_665_counts_as_stack_refresh_buff(self):
        raw = frame(0.0, 0x03F3, hero(279, 1500, 1, 17))
        raw += frame(0.0, 0x03F3, hero(267, 1504, 1, 21))
        raw += frame(1.0, 0x043E, struct.pack(">IIeIH6x", 1504, 1504, 6.0, 7329, 665))
        for i in range(25):
            raw += frame(2.0 + i * 2.0, 0x0441, struct.pack(">IIe4x", 1504, 7329, 6.0))
        raw += frame(60.0, 0x0470, b"\0")
        check = replay_chunks(raw)["checks"]["buff_0441_no_flood"]
        self.assertTrue(check["pass"], check)
        self.assertTrue(check["value"].startswith("0 non-stack"))

    def test_permanent_boot_controllers_use_max_bucket0_outside_stat18(self):
        def walk(*, defs, cancel_all=False, speed=4.2):
            lyra = bytearray(hero(269, 1502, 1, 17))
            struct.pack_into(">fff", lyra, 18, 0.0, 0.0, 0.0)
            struct.pack_into(">f", lyra, 74, 3.7)
            raw = frame(0.0, 0x03F3, lyra)
            for idx, bdef in enumerate(defs, start=1):
                raw += frame(
                    35.0,
                    0x043E,
                    struct.pack(">IIeIH6x", 1502, 1502, -0.01, 7000 + idx, bdef),
                )
            if cancel_all:
                for idx in range(1, len(defs) + 1):
                    raw += frame(36.0, 0x0445, struct.pack(">II6x", 1502, 7000 + idx))
            raw += frame(40.0, 0x042E, struct.pack(">Iff2x", 1502, 0.0, 0.0))
            raw += frame(41.0, 0x03FB, struct.pack(">IfffB5x", 1502, speed, 0.0, 0.0, 0))
            raw += frame(45.0, 0x0470, b"\0")
            return replay_chunks(raw)["metrics"]["movement"]

        # Halcyon Chargers grants both 275 (+0.3) and 277 (+0.5); bucket 0 takes MAX = +0.5
        # (3.7 + 0.5 = 4.2, +13.5% over StatBlock[18] alone) without summing to +0.8 (4.5).
        ok = walk(defs=(275, 277), speed=4.2)
        self.assertEqual(ok["walk_segments_evaluated"], 1)
        self.assertEqual(ok["walk_segments_over_10pct_fast"], 0)
        # Summing 0.3 + 0.5 would falsely permit 4.9 (> +10% above 4.2); MAX rejects it.
        too_fast = walk(defs=(275, 277), speed=4.9)
        self.assertEqual(too_fast["walk_segments_over_10pct_fast"], 1)
        # Cancelling the boot controllers drops bucket 0 back to 0.0 so 4.2 exceeds +10%.
        cancelled = walk(defs=(275, 277), cancel_all=True, speed=4.2)
        self.assertEqual(cancelled["walk_segments_over_10pct_fast"], 1)
        # SprintBoots (274 = +0.3) allows 4.0 but rejects 4.5.
        self.assertEqual(walk(defs=(274,), speed=4.0)["walk_segments_over_10pct_fast"], 0)
        self.assertEqual(walk(defs=(274,), speed=4.5)["walk_segments_over_10pct_fast"], 1)

    def test_bucket0_boots_drive_dead_reckoning_rise_death_clear_and_homeguard(self):
        # 1. Dead-reckoning (`hero_042e_err1`) includes active bucket-0 speed (+0.5 from 276)
        #    without false >1u drift over a 2.5s walk.
        lyra = bytearray(hero(269, 1502, 1, 17))
        struct.pack_into(">fff", lyra, 18, 0.0, 0.0, 0.0)
        struct.pack_into(">f", lyra, 74, 3.7)
        raw = frame(0.0, 0x03F3, lyra)
        raw += frame(35.0, 0x043E, struct.pack(">IIeIH6x", 1502, 1502, -0.01, 7101, 276))
        raw += frame(40.0, 0x042E, struct.pack(">Iff2x", 1502, 0.0, 0.0))
        raw += frame(40.0, 0x03F8, struct.pack(">Bff5x", 17, 20.0, 0.0))
        # After 2.5s at 3.7 + 0.5 = 4.2 u/s, hero reaches x = 10.5u (without bucket 0: 9.25u -> err 1.25u > 1u).
        raw += frame(42.5, 0x042E, struct.pack(">Iff2x", 1502, 10.5, 0.0))
        raw += frame(45.0, 0x0470, b"\0")
        dr = replay_chunks(raw)["checks"]["hero_no_oscillation_or_large_042e_drift"]
        self.assertTrue(dr["pass"], dr)
        self.assertIn("042e_err>1u_max=0.0/m", dr["value"])

        # 2. Rise death clears BUFF 274 (f2c=0), so a hero that dies and sells SprintBoots
        #    before respawn cannot falsely claim +0.3 bucket-0 speed after respawning.
        mode = b"*GameMode_5v5_SoloBots*".ljust(69, b"\0")
        rise_raw = frame(0.0, 0x046F, mode) + frame(0.0, 0x03F3, lyra)
        rise_raw += frame(35.0, 0x043E, struct.pack(">IIeIH6x", 1502, 1502, -1.0, 7102, 274))
        rise_raw += frame(36.0, 0x0430, struct.pack(">II6x", 1502, 1502))
        rise_raw += frame(38.0, 0x0432, struct.pack(">Ifff6x", 1502, 0.0, 0.0, 0.0))
        rise_raw += frame(60.0, 0x042E, struct.pack(">Iff2x", 1502, 0.0, 0.0))
        rise_raw += frame(61.0, 0x03FB, struct.pack(">IfffB5x", 1502, 4.2, 0.0, 0.0, 0))
        rise_raw += frame(65.0, 0x0470, b"\0")
        self.assertEqual(
            replay_chunks(rise_raw)["metrics"]["movement"]["walk_segments_over_10pct_fast"],
            1,
        )

        # 3. Rise homeguard departure after buying SprintBoots (BUFF 274, 0 0x041C[18]) uses
        #    walk_speed = base (3.9) + bucket 0 (0.3) + homeguard (2.05) = 6.25 u/s; buying
        #    274 at or after launch is rejected.
        def rise_sprint_homeguard(buy_at):
            pt, launch, end = 790.0, 788.55, 798.45
            spawn = bytearray(hero(397, 1505, 2, 21))
            struct.pack_into(">f", spawn, 74, 3.9)
            goal = bytes.fromhex("1542619f1441afbeec")
            first = frame(pt - 10, 0x03F3, hero(925, 1500, 1, 14))
            first += frame(pt - 10, 0x03F3, spawn)
            events = [
                (782.15, 0x043E, bytes.fromhex("000005e1000005e144000031000c0019000000000000")),
                (786.10, 0x0446, bytes.fromhex("000005e10031000c000000000000")),
                (786.10, 0x0409, bytes.fromhex("000005e142ca00003d75c28fc0400000000000000000")),
                (786.10, 0x041E, bytes.fromhex("000005e1000005e14413600000050000000000000000")),
                (786.10, 0x0445, bytes.fromhex("000005e10031000c000000000000")),
                (buy_at, 0x043E, struct.pack(">IIeIH6x", 1505, 1505, -1.0, 7105, 274)),
                (launch, 0x03F8, goal + bytes(5)),
            ]
            for when, op, data in sorted(events, key=lambda entry: entry[0]):
                first += frame(when, op, data)
            spawn[18:30] = bytes.fromhex("42ba2f703d75c28f3fb6b261")
            second = frame(pt, 0x03F3, spawn)
            second += frame(pt, 0x043E, struct.pack(">IIeIH6x", 1505, 1505, -1.0, 7105, 274))
            second += frame(pt, 0x03F8, goal)
            second += frame(end, 0x03F8, bytes.fromhex("1542426be141afbeec0000000000"))
            second += frame(end, 0x042E, bytes.fromhex("000005e1425f19fd41b0adb00000"))
            return checkpoint_metrics(first, second)["corr_042e_gt5u_jumps"]

        self.assertEqual(rise_sprint_homeguard(786.45), 0)
        self.assertEqual(rise_sprint_homeguard(788.55), 1)
        self.assertEqual(rise_sprint_homeguard(788.60), 1)


if __name__ == "__main__":
    unittest.main()
