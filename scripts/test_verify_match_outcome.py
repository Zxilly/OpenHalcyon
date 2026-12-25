import struct
import unittest

from verify_match_outcome import aral_interactions, verify


def record(op, body):
    return op, len(body) + 2, body


def statistics(*amounts):
    body = bytearray(1614)
    struct.pack_into(">4f", body, 1596, *amounts)
    return record(0x048D, body)


class Outcomes(unittest.TestCase):
    def test_aral_01_interaction_clock_charges_each_initial_timer_in_full(self):
        # Original 01, 048D+0x2c0 and the first 0433 after each death.
        # Intermediate arrival times do not determine the clock.
        report = bytearray(1614)
        struct.pack_into(">6I", report, 0, *range(1500, 1506))
        report[704:728] = bytes.fromhex(
            "419e090b0000000041b3e6444137f91340afe4ee417a892c"
        )
        rows = [(0.0, 0x03EF, b"")]
        for raw in (
            "000005df414fdf9f",
            "000005df4180465f",
            "000005df418f7ded",
            "000005df41a99e7d",
            "000005df41bd42ce",
            "000005e041cc4783",
            "000005e141d7977c",
            "000005de41e5982b",
            "000005df41e5a6d9",
            "000005dc41eab911",
        ):
            timer = bytes.fromhex(raw)
            rows.extend([(0, 0x0430, timer[:4]), (0, 0x0433, timer)])
            if raw == "000005df41a99e7d":
                rows.append((0, 0x0433, bytes.fromhex("000005df4115dd11")))
            if raw == "000005e141d7977c":
                rows.append((0, 0x0433, bytes.fromhex("000005e140fa2335")))
        # 1500 dies at #44045, with just over nine seconds left.
        # The full 29.340-second timer at #44063 still counts.
        elapsed = 287.50783920288086
        expected = {1500: 85, 1502: 97, 1503: 32, 1504: 24, 1505: 68}
        self.assertEqual(aral_interactions(rows, elapsed, report), expected)
        self.assertEqual(aral_interactions([], elapsed, bytes(1614)), {})
        with self.assertRaisesRegex(ValueError, "incomplete"):
            aral_interactions(rows[:-1], elapsed, report)
        with self.assertRaisesRegex(ValueError, "missing first 0433"):
            aral_interactions(
                [*rows[:-1], (0, 0x0432, bytes.fromhex("000005dc"))], elapsed, report
            )
        with self.assertRaisesRegex(ValueError, "disagree"):
            aral_interactions(rows[:-2], elapsed, report)
        struct.pack_into(">f", report, 704, 19.72)
        with self.assertRaisesRegex(ValueError, "disagree"):
            aral_interactions(rows, elapsed, report)

    def test_surrender_requires_the_opposite_winner_only_for_an_observed_pass(self):
        # Active entries from ARAL 01 #43041 and 02 #26276. Unused slots
        # are unspecified. A passed vote can have two absent teammates.
        def board(header, votes, cooldowns, state):
            body = bytearray([0xFF] * 151) + bytearray(7)
            body[:16] = bytes.fromhex(header)
            body[68:71] = bytes.fromhex(votes)
            body[84:96] = bytes.fromhex(cooldowns)
            body[148:151] = bytes.fromhex(state)
            return body

        red = board(
            "438fc14b000005dd000005df000005e1",
            "030301",
            "43c4414b43c4414b43c4414b",
            "020203",
        )
        blue = board(
            "434602ac000005de000005dc000005e0",
            "030101",
            "43967e6443967e6400000000",
            "010203",
        )
        packets = [record(0x046F, b"*GameMode_Aral_Casual*".ljust(70, b"\0"))]
        actors = range(1500, 1506)
        for actor in actors:
            spawn = bytearray(750)
            struct.pack_into(">I", spawn, 8, actor)
            struct.pack_into(">ff", spawn, 290, 2000, 4)
            packets.append(record(0x03F3, spawn))
        report = bytearray(1614)
        struct.pack_into(">6I", report, 0, *actors)
        report[64:70] = bytes([1, 2] * 3)
        report[1580:1582] = bytes([1, 2])
        stats = record(0x048D, report)
        blue_wins = record(0x03F1, bytes.fromhex("000000010200"))
        red_wins = record(0x03F1, bytes.fromhex("000000020200"))
        verify([*packets, stats, red_wins])
        for body, winner, loser in (
            (red, blue_wins, red_wins),
            (blue, red_wins, blue_wins),
        ):
            for width in (151, 155, 158):
                passed = record(0x0473, body[:width])
                verify([*packets, passed, passed, stats, winner])
                with self.assertRaisesRegex(ValueError, "0473.*03F1"):
                    verify([*packets, passed, stats, loser])
        verify([(0x0473, 160, red[:46]), stats, red_wins], preview=True)
        with self.assertRaisesRegex(ValueError, "conflicting"):
            verify(
                [*packets, record(0x0473, red), record(0x0473, blue), stats, red_wins]
            )
        with self.assertRaisesRegex(ValueError, "board size"):
            verify([*packets, record(0x0473, blue[:150]), stats, red_wins])
        for offset, replacement, error in (
            (0, "7f800000", "deadline"),
            (4, "000005e0", "048D team"),
            (4, "000005df", "voters"),
            (68, "030303", "votes"),
            (68, "030201", "ARAL 0473"),
            (68, "040101", "votes"),
            (84, "bf800000", "cooldown"),
            (148, "00", "team"),
            (150, "02", "votes"),
        ):
            with self.subTest(offset=offset, value=replacement):
                changed = red.copy()
                changed[offset : offset + len(replacement) // 2] = bytes.fromhex(
                    replacement
                )
                with self.assertRaisesRegex(ValueError, error):
                    verify([*packets, record(0x0473, changed), stats, blue_wins])

    def test_aral_shatter_precedes_crystal_death_without_a_speed_change(self):
        # Game 00 #98493–98495 includes an unrelated position correction
        # between the shatter and death. The previous host inserted 0476.
        packets = [record(0x046F, b"*GameMode_Aral_Casual*".ljust(70, b"\0"))]
        heroes = range(1500, 1506)
        for actor in heroes:
            spawn = bytearray(750)
            struct.pack_into(">I", spawn, 8, actor)
            struct.pack_into(">ff", spawn, 290, 2000, 4)
            packets.append(record(0x03F3, spawn))
        packets.append(record(0x03F2, struct.pack(">III", 292, 0, 2001)))
        shatter = record(0x0452, bytes(6))
        correction = record(0x042E, bytes.fromhex("00003ba2c2720000412800000000"))
        death = record(0x0430, bytes.fromhex("000007d1000005de000000000000"))
        speed = record(0x0476, bytes.fromhex("3e8000000000"))
        report = bytearray(1614)
        struct.pack_into(">6I", report, 0, *heroes)
        struct.pack_into(">6B", report, 64, 1, 1, 2, 1, 2, 2)
        struct.pack_into(">2B", report, 1580, 1, 2)
        end = [record(0x048D, report), record(0x03F1, bytes.fromhex("000000020000"))]
        verify([*packets, shatter, correction, death, *end])
        verify([*packets, shatter, death, *end])
        # ARAL 00 #67405. A failed ballot permits a later crystal finish.
        board = bytearray(158)
        board[:16] = bytes.fromhex("43a70077000005df000005dc000005dd")
        board[68:71] = bytes.fromhex("010102")
        board[148:151] = bytes.fromhex("010303")
        verify([*packets, record(0x0473, board), shatter, death, *end])
        board[70] = 1
        board[149] = 2
        with self.assertRaisesRegex(ValueError, "0473.*03F1"):
            verify([*packets, record(0x0473, board), shatter, death, *end])
        # ARAL 06 and 07 have unscored hero deaths after shatter. Check
        # the host's extension of the same rule to a tower's final hit.
        turret = bytearray(126)
        struct.pack_into(">I4xI", turret, 0, 300, 2007)
        turret[121] = 1
        declared = record(0x03F2, turret)
        late = record(0x0430, struct.pack(">II6x", 1505, 2007))
        verify([*packets, declared, shatter, death, late, *end])
        with self.assertRaisesRegex(ValueError, "1505 turret deaths"):
            verify([*packets, declared, late, shatter, death, *end])
        with self.assertRaisesRegex(ValueError, "0476"):
            verify([*packets, shatter, speed, death, *end])
        with self.assertRaisesRegex(ValueError, "crystal death"):
            verify([*packets, death, shatter, *end])

    def test_live_aral_clock_freezes_before_a_tower_falls_between_payments(self):
        # b98d3255 offline replay. 0451 at 300.000, tower 2015 falls at
        # 300.350, the next ordinary income pair follows at 300.800.
        packets = [record(0x046F, b"*GameMode_Aral_Casual*".ljust(70, b"\0"))]
        heroes = range(1500, 1506)
        for actor in heroes:
            spawn = bytearray(750)
            struct.pack_into(">I", spawn, 8, actor)
            struct.pack_into(">ff", spawn, 290, 2000, 4)
            packets.append(record(0x03F3, spawn))
        tower = bytearray(126)
        struct.pack_into(">I4xI", tower, 0, 300, 2015)
        tower[121] = 2
        packets.append(record(0x03F2, tower))
        income = [
            record(
                0x041D, struct.pack(">I", actor) + bytes.fromhex("41700000060000000000")
            )
            for actor in reversed(heroes)
        ]
        packets.extend(income * 270)
        exact = record(0x0451, bytes.fromhex("439600000000"))
        later = [
            record(0x0430, bytes.fromhex("000007df000005dc000000000000")),
            record(0x041D, bytes.fromhex("000005e043960000060001000000")),
            record(0x041D, bytes.fromhex("000005de43960000060001000000")),
            record(0x041D, bytes.fromhex("000005dc43960000060001000000")),
        ]
        report = bytearray(1614)
        struct.pack_into(">6I", report, 0, *heroes)
        struct.pack_into(">6B", report, 64, 1, 2, 1, 2, 1, 2)
        struct.pack_into(">6H", report, 544, *([6050] * 6))
        struct.pack_into(">8f", report, 1500, 6050, 6050, 4, 4, 10850, 10550, 4, 4)
        struct.pack_into(">2B", report, 1580, 1, 2)
        report[1588] = report[1594] = 1
        end = [
            *(income * 300),
            record(0x0451, bytes.fromhex("441600000000")),
            record(0x048D, report),
            record(0x03F1, bytes.fromhex("000000010200")),
        ]
        verify([*packets, exact, *later, *end])
        # The original ARAL team columns remain blank even with all
        # five enemy towers down. Neither jungle column has a producer.
        for offset, reason in (
            (0x20B, "jungle farm for 1505 at 0x200"),
            (0x241, "jungle farm for 1500 at 0x240"),
            (0x60C, "first objective time"),
            (0x62B, "first objective time"),
            (0x636, "dragon capture"),
            (0x639, "dragon capture"),
        ):
            with self.subTest(offset=hex(offset)):
                report[offset] = 1
                with self.assertRaisesRegex(ValueError, reason):
                    verify([*packets, exact, *later, *end])
                report[offset] = 0
        with self.assertRaisesRegex(ValueError, "048D team 1 average"):
            verify([*packets, *later, exact, *end])
        # A clock near the boundary cannot pin a snapshot. The original
        # 0451 in ARAL 04 reports 599.391, before the last tenth.
        end[-3] = record(0x0451, bytes.fromhex("4415d90b0000"))
        with self.assertRaisesRegex(ValueError, "048D team 1 average at 0x5ec"):
            verify([*packets, exact, *later, *end])

    def test_solo_report_reconstructs_damage_across_ten_noncontiguous_actors(self):
        # c65272bb #8487 to #9743. Actor 1522's eight weapon hits on
        # 1515 and the original final 048D words at +0x80 and +0xC0.
        heroes = [1500, *range(1515, 1524)]
        packets = [record(0x046F, b"*GameMode_5v5_SoloBots*".ljust(70, b"\0"))]
        for actor in heroes:
            packets.append(record(0x03F3, struct.pack(">I4xI", 273, actor)))
        hit = record(
            0x041E, bytes.fromhex("000005eb000005f2c1ecec4f00050000000000000000")
        )
        packets.extend([hit] * 8)
        report = bytearray(1614)
        struct.pack_into(">10I", report, 0, *heroes)
        struct.pack_into(">2B", report, 1580, 1, 2)
        report[128:132] = report[192:196] = bytes.fromhex("436cec4f")
        # c65272bb reports different rates for 1517 and 1521 even
        # though both have zero hero damage and 75 jungle impacts.
        report[716:720] = bytes.fromhex("419ea500")
        report[732:736] = bytes.fromhex("41c389e2")
        end = [record(0x048D, report), record(0x03F1, bytes.fromhex("000000020200"))]
        verify([*packets, *end])
        for invalid in (-1.0, float("nan"), float("inf")):
            struct.pack_into(">f", report, 704, invalid)
            with self.assertRaisesRegex(ValueError, "interaction rate at slot 0"):
                verify([*packets, *end])
        struct.pack_into(">f", report, 704, 0)
        for unused in (0, 0xFFFFFFFF):
            struct.pack_into(">I", report, 40, unused)
            struct.pack_into(">f", report, 744, 1)
            with self.assertRaisesRegex(ValueError, "empty slot 10"):
                verify([*packets, *end])
        struct.pack_into(">f", report, 744, 0)
        with self.assertRaisesRegex(ValueError, "1522 hero"):
            verify([*packets[:-1], *end])
        report[192:196] = bytes(4)
        with self.assertRaisesRegex(ValueError, "1522 weapon"):
            verify([*packets, *end])

    def test_rise_turret_finisher_and_fallen_tower_are_distinct_counters(self):
        # Old hosted Rise Very Easy, t=1222.650. Tower 2107 killed
        # player 1500. Heroes 1507 and 1501 received 202 and 101 gold.
        packets = [record(0x046F, b"*GameMode_5v5_SoloBots*".ljust(70, b"\0"))]
        heroes = range(1500, 1510)
        for actor in heroes:
            packets.append(record(0x03F3, struct.pack(">I4xI", 273, actor)))
        tower = bytearray(126)
        struct.pack_into(">I4xI", tower, 0, 341, 2107)
        tower[121] = 2
        death = record(0x0430, bytes.fromhex("000005dc0000083b000000000000"))
        packets.extend(
            [
                record(0x03F2, tower),
                death,
                record(0x041D, bytes.fromhex("000005e3434a0000060001000000")),
                record(
                    0x041C,
                    bytes.fromhex("000005e3ffffffff3f80000029000000000000000000"),
                ),
                record(0x041D, bytes.fromhex("000005dd42ca0000060001000000")),
                record(0x041D, bytes.fromhex("000005dd3f8000000b0001000000")),
            ]
        )
        report = bytearray(1614)
        struct.pack_into(">10I", report, 0, *heroes)
        struct.pack_into(">10B", report, 64, *([1, 2] * 5))
        struct.pack_into(">2B", report, 1580, 2, 1)
        end = [record(0x048D, report), record(0x03F1, bytes.fromhex("000000010200"))]
        with self.assertRaisesRegex(ValueError, "1500 turret deaths"):
            verify([*packets, *end])
        report[608] = 1
        verify([*packets, *end])
        # The host stores a byte even if the running count exceeds it.
        report[608] = 255
        verify([*packets, *([death] * 255), *end])
        report[608] = 1
        # Destroy the enemy tower and crystal. Only the first counts for
        # the winning team, which is the second team in this report.
        packets.extend(
            [
                record(0x0430, struct.pack(">II6x", 2107, 1504)),
                record(0x03F2, struct.pack(">III", 296, 0, 2100)),
                record(0x0452, bytes(6)),
                record(0x0430, struct.pack(">II6x", 2100, 1504)),
            ]
        )
        end[-1] = record(0x03F1, bytes.fromhex("000000010000"))
        report[1595] = 1
        # Rise can send objective times, jungle farm and dragon counts.
        struct.pack_into(">f", report, 0x610, 1200.0)
        report[0x201] = report[0x241] = report[0x637] = 1
        verify([*packets, *end])
        report[1595] = 2
        with self.assertRaisesRegex(ValueError, "team 1 turret count"):
            verify([*packets, *end])

    def test_aral_camera_count_joins_point_activations_by_owner_and_instance(self):
        # ARAL 01, 1719/3351 (Vision Totem) and 2276/3661 (Scout Trap).
        camera = record(0x043D, bytes.fromhex("000005de0000020e000007d10000"))
        trap = record(0x043D, bytes.fromhex("000005e000000206000007d30000"))
        place_camera = record(
            0x044C, bytes.fromhex("000005de000007d1ffffffffc0fc8fbd412fd2f00100")
        )
        place_trap = record(
            0x044C, bytes.fromhex("000005e0000007d3ffffffff3eba6440bf98f32e0100")
        )
        packets = [record(0x046F, b"*GameMode_Aral_Casual*".ljust(70, b"\0"))]
        heroes = [1504, 1500, 1501, 1502, 1503, 1505]
        for actor in heroes:
            spawn = bytearray(750)
            struct.pack_into(">I", spawn, 8, actor)
            struct.pack_into(">ff", spawn, 290, 2000, 4)
            packets.append(record(0x03F3, spawn))
        report = bytearray(1614)
        struct.pack_into(">6I", report, 0, *heroes)
        struct.pack_into(">6B", report, 64, 1, 1, 2, 1, 2, 2)
        struct.pack_into(">2B", report, 1580, 1, 2)
        report[627] = 1
        end = [record(0x048D, report), record(0x03F1, bytes.fromhex("000000020200"))]
        verify([*packets, camera, trap, place_camera, place_trap, *end])
        # A grant refresh is not a deployment. A different owner may have
        # the same instance, and a mode-2 use does not target the ground.
        same_handle = record(0x043D, bytes.fromhex("000005e000000206000007d10000"))
        self_use = record(0x044C, place_camera[2][:-2] + bytes((2, 0)))
        verify([*packets, camera, camera, same_handle, place_camera, self_use, *end])
        for invalid in (
            [place_camera, camera],
            [trap, place_trap],
            [camera, self_use],
            [camera, place_camera, place_camera],
        ):
            with self.assertRaisesRegex(ValueError, "048D player 1502 camera count"):
                verify([*packets, *invalid, *end])

    def test_aral_first_sighting_of_an_existing_enemy_camera_counts_once(self):
        # Local b98d3255, viewer 1502. Camera 3178 first appears in brush
        # at 398.500 (records 37693–37697, one-based) and drains HP at 398.800.
        settings = record(0x03E9, struct.pack(">I", 1502))
        packets = [record(0x046F, b"*GameMode_Aral_Casual*".ljust(70, b"\0"))]
        heroes = range(1500, 1506)
        for actor in heroes:
            spawn = bytearray(750)
            struct.pack_into(">I", spawn, 8, actor)
            struct.pack_into(">ff", spawn, 290, 2000, 4)
            packets.append(record(0x03F3, spawn))
        grant = record(0x043D, bytes.fromhex("000005df0000020e000007d10000"))
        camera = record(
            0x03F2,
            bytes.fromhex(
                "00000188c10b41da00000c6a40eff9e03d192e1f4114dcba3f80000000000000"
                "0000000000000000000000000000000000000000000000000000000000000000"
                "0000000000000000000000000000000000000000000000000101010101010101"
                "00000100000000000000000000000000000005dfef010001ff0200000000"
            ),
        )
        aura = record(
            0x043E, bytes.fromhex("00000c6a000005dfbc00000079c8011f000000000000")
        )
        neutral = record(0x042B, bytes.fromhex("00000c6a00030000000000000000"))
        exposed = record(0x042B, bytes.fromhex("00000c6a01030307000000000000"))
        friendly = record(0x042B, bytes.fromhex("00000c6a02030f07000000000000"))
        revealed = [camera, aura, neutral, exposed, friendly]
        report = bytearray(1614)
        struct.pack_into(">6I", report, 0, *heroes)
        struct.pack_into(">6B", report, 64, 1, 2, 1, 2, 1, 2)
        struct.pack_into(">2B", report, 1580, 1, 2)
        report[627] = 1
        end = [record(0x048D, report), record(0x03F1, bytes.fromhex("000000020200"))]
        verify([settings, *packets, grant, *revealed, *revealed, *end])
        # A known activation and a reappearance of the same camera supply
        # one deployment. A fresh sight mask never excuses a missing use.
        activation = record(
            0x044C, bytes.fromhex("000005df000007d1ffffffff40eff9e04114dcba0100")
        )
        fresh = record(0x042B, bytes.fromhex("00000c6a01010100000000000000"))
        verify([settings, *packets, grant, activation, *revealed, *end])
        bad_source = record(0x043E, aura[2].replace(b"\x05\xdf", b"\x05\xde"))
        bad_aura = record(0x043E, aura[2].replace(b"\x01\x1f", b"\x00\x18"))
        hidden = record(0x042B, bytes.fromhex("00000c6a01030000000000000000"))
        hidden_outside = record(0x042B, bytes.fromhex("00000c6a01030100000000000000"))
        hidden_stealth = record(0x042B, bytes.fromhex("00000c6a01070300000000000000"))
        for invalid in (
            [settings, *packets, *revealed],
            [settings, *packets, grant, camera, bad_source, neutral, exposed],
            [settings, *packets, grant, camera, bad_aura, neutral, exposed],
            [settings, *packets, grant, camera, aura, neutral, hidden, exposed],
            [settings, *packets, grant, camera, aura, neutral, hidden_outside, exposed],
            [settings, *packets, grant, camera, aura, neutral, hidden_stealth, exposed],
            [settings, *packets, grant, camera, aura, neutral, fresh, *revealed],
            [settings, *packets, grant, camera, aura, neutral, friendly, exposed],
            [settings, *packets, grant, camera, *revealed],
            [record(0x03E9, struct.pack(">I", 1501)), *packets, grant, *revealed],
            [*packets, grant, *revealed],
        ):
            with self.assertRaisesRegex(ValueError, "048D player 1503 camera count"):
                verify([*invalid, *end])
        report[627] = 2
        with self.assertRaisesRegex(ValueError, "048D player 1503 camera count"):
            verify([settings, *packets, grant, *revealed, *revealed, *end])
        # Reverse sides. The owner's full-sight row now precedes the viewer.
        # A camera already in stealth keeps the same auxiliary sight mask.
        report[627] = 1
        report[66:68] = bytes((2, 1))
        swapped = bytearray(camera[2])
        swapped[121] = 1
        for required, mask, owner_aux, enemy_aux in (
            (1, 1, 1, 1),
            (5, 5, 1, 1),
            (5, 4, 0, 1),
            (3, 0, 7, 7),
            (3, 3, 7, 0),
            (7, 1, 7, 7),
            (7, 3, 7, 7),
            (7, 7, 7, 7),
            (7, 7, 7, 0),
        ):
            rows = [
                record(
                    0x042B,
                    struct.pack(">I4B6x", 3178, team, required, row_mask, aux),
                )
                for team, row_mask, aux in (
                    (0, 0, 0),
                    (1, 15, owner_aux),
                    (2, mask, enemy_aux),
                )
            ]
            verify(
                [settings, *packets, grant, record(0x03F2, swapped), aura, *rows, *end]
            )

    def test_aral_turret_finisher_and_hero_credit_survive_the_income_boundary(self):
        # ARAL 00, 1505 killed by 2007. The following bounty and 041C/41
        # belong to 1500. Use this fragment with a controlled 5-minute clock.
        packets = [record(0x046F, b"*GameMode_Aral_Casual*".ljust(70, b"\0"))]
        heroes = range(1500, 1506)
        for actor in heroes:
            spawn = bytearray(750)
            struct.pack_into(">I", spawn, 8, actor)
            struct.pack_into(">ff", spawn, 290, 2000, 4)
            packets.append(record(0x03F3, spawn))
        tower = bytearray(126)
        struct.pack_into(">I4xI", tower, 0, 300, 2007)
        tower[121] = 1
        packets.append(record(0x03F2, tower))
        pulse = [
            record(0x041D, struct.pack(">I", actor) + bytes.fromhex("41700000060000000000"))
            for actor in heroes
        ]
        packets.extend(pulse * 270)
        packets.extend([
            record(0x0430, bytes.fromhex("000005e1000007d7000000000000")),
            record(0x041C, bytes.fromhex("000005e1ffffffff3f8000002a000000000000000000")),
            record(0x041D, bytes.fromhex("000005dc43bb8000060001000000")),
            record(0x041C, bytes.fromhex("000005dcffffffff3f80000029000000000000000000")),
            record(0x0430, bytes.fromhex("000007d7000005e0000000000000")),
            record(0x041D, bytes.fromhex("000005e142520000060001000000")),
            record(0x041D, bytes.fromhex("000005e03f8000000e0001000000")),
            *pulse,
        ])
        report = bytearray(1614)
        struct.pack_into(">6I", report, 0, *heroes)
        struct.pack_into(">6B", report, 64, 1, 1, 2, 1, 2, 2)
        struct.pack_into(">6H", report, 480, 0, 0, 0, 0, 1, 0)
        struct.pack_into(">6H", report, 544, 6425, 6050, 6050, 6050, 6050, 6102)
        report[613] = 1
        struct.pack_into(">4f", report, 1500, 6175, 6067.5, 4, 4)
        struct.pack_into(">6B", report, 1580, 1, 2, 1, 0, 0, 1)
        report[1595] = 1
        packets.extend([record(0x048D, report), record(0x03F1, bytes.fromhex("000000020200"))])
        verify(packets)
        for offset in (480, 544, 613, 1504, 1582, 1585, 1595):
            report[offset] ^= 1
            with self.assertRaisesRegex(ValueError, "048D"):
                verify(packets)
            report[offset] ^= 1
        # ARAL 01 #6079–6082. A camera kill after minute five pays gold
        # without changing the earlier sample or any of the turret counts.
        camera = [
            record(0x03F2, struct.pack(">I4xI", 392, 4402)),
            record(0x0430, bytes.fromhex("00001132000005dc000000000000")),
            record(0x041D, bytes.fromhex("00001132bc38990d000001000000")),
            record(0x043E, bytes.fromhex("0000113200001132406600001259003d000000000000")),
            record(0x041D, bytes.fromhex("000005dc40a00000060000000000")),
        ]
        verify([*packets[:-2], *camera, *packets[-2:]])
        with self.assertRaisesRegex(ValueError, "camera bounty"):
            verify([*packets[:-2], *camera[:-1], *packets[-2:]])

    def test_ambient_column_counts_original_fractional_payouts_once(self):
        # ARAL 00 #6853 and #6855. A checkpoint repeats the first instance.
        payout = record(0x043F, bytes.fromhex(
            "000005e1000005e1340000001305002c00014252000000000000000000000000000000000000"
        ))
        stacks = record(0x043F, bytes.fromhex(
            "000005e1000005e1bc0000001306002d00350000000000000000000000000000000000000000"
        ))
        report = bytearray(1614)
        struct.pack_into(">2I", report, 0, 1500, 1505)
        struct.pack_into(">f", report, 420, 52.5)
        packets = [payout, stacks, payout, record(0x048D, report),
                   record(0x03F1, bytes.fromhex("000000020200"))]
        verify(packets)
        for incorrect in (53, 105, 52.5 + 15):
            struct.pack_into(">f", report, 420, incorrect)
            with self.assertRaisesRegex(ValueError, "1505 ambient gold"):
                verify(packets)

    def test_aral_personal_turret_column_omits_crystal_and_tracks_player_order(self):
        packets = [
            record(0x03F3, struct.pack(">I4xI", 285, actor))
            for actor in range(1500, 1506)
        ]
        # ARAL 00, raw impacts at #43643 and #98475. Put the turret
        # attacker in slot one so the audit must read the player column.
        tower = bytes.fromhex("000007df000005dcc33776d500010100000000000000")
        crystal = bytes.fromhex("000007d1000005dec34ac5d900050100000000000000")
        packets.extend([
            record(0x03F2, struct.pack(">III", 300, 0, 2015)),
            record(0x03F2, struct.pack(">III", 292, 0, 2001)),
            record(0x041E, tower),
            record(0x041E, crystal),
        ])
        report = bytearray(1614)
        struct.pack_into(">6I", report, 0, 1502, 1500, 1501, 1503, 1504, 1505)
        struct.pack_into(">4I", report, 1596, 0x433776D5, 0, 0x434AC5D9, 0)
        struct.pack_into(">I", report, 356, 0x433776D5)
        result = record(0x03F1, bytes.fromhex("000000020200"))
        verify([*packets, record(0x048D, report), result])
        struct.pack_into(">I", report, 352, 0x434AC5D9)
        with self.assertRaisesRegex(ValueError, "player 1502 tower"):
            verify([*packets, record(0x048D, report), result])

    def test_blackclaw_structure_damage_does_not_type_its_spell_hits(self):
        packets = [
            record(0x03F2, struct.pack(">III", 339, 0, 2011)),
            record(0x03F2, struct.pack(">III", 333, 0, 19457)),
            record(0x041E, struct.pack(">IIfHB7x", 2011, 19457, -100.0, 5, 4)),
            record(0x0430, struct.pack(">I", 19457)),
            record(
                0x041E, bytes.fromhex("000005e200004c01c23b7de5000a0100000000000000")
            ),
            statistics(0, 100, 0, 0),
            record(0x03F1, bytes.fromhex("000000020200")),
        ]
        self.assertEqual(verify(packets)[6], 0)

    def test_minion_dies_before_impact(self):
        packets = [
            record(0x03F2, struct.pack(">III", 339, 0, 2011)),
            record(0x03F2, struct.pack(">III", 335, 0, 0x2119)),
            record(0x0430, struct.pack(">I", 0x2119)),
            # c65272bb, 72.121 seconds.
            record(
                0x041E, bytes.fromhex("000007db00002119c148000000050400000000000000")
            ),
            statistics(0, 12.5, 0, 0),
            record(0x03F1, bytes.fromhex("000000020200")),
        ]
        self.assertEqual(verify(packets)[:4], (2, "surrender", "", ""))
        self.assertEqual(verify(packets)[6], 1)
        lost = bytearray(packets[3][2])
        lost[14] = 0
        with self.assertRaisesRegex(ValueError, "lost minion"):
            verify([*packets[:3], record(0x041E, lost), *packets[4:]])
        packets[-2] = statistics(12.5, 0, 0, 0)
        with self.assertRaisesRegex(ValueError, "tower_other"):
            verify(packets)

    def test_winner_requires_enemy_crystal_death_and_preview_keeps_unknowns(self):
        packets = [
            record(0x03F2, struct.pack(">III", 292, 0, 2001)),
            record(0x0452, bytes(6)),
            record(0x0430, struct.pack(">I", 2001)),
            (0x048D, 1616, bytes(46)),
            record(0x03F1, bytes.fromhex("000000020000")),
        ]
        row = verify(packets, preview=True)
        self.assertEqual(row[:4], (2, "crystal", 1, 2))
        self.assertEqual(row[-5:], ("",) * 5)
        for bad in (
            packets[2:],
            packets[:-1],
            packets[:-2] + packets[-1:],
            packets[:-1] + [record(0x03F1, bytes.fromhex("000000010000"))],
            packets[:-1] + [record(0x03F1, bytes.fromhex("000000020200"))],
        ):
            with self.assertRaises(ValueError):
                verify(bad, preview=True)
