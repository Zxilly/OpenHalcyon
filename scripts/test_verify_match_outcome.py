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
