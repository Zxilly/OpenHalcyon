import struct
import unittest

from verify_match_outcome import verify


def record(op, body):
    return op, len(body) + 2, body


def statistics(*amounts):
    body = bytearray(1614)
    struct.pack_into(">4f", body, 1596, *amounts)
    return record(0x048D, body)


class Outcomes(unittest.TestCase):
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
