import struct
import unittest

from verify_aral_tower_rewards import TowerRewards, checked


# ARAL 04 #80399..80411. Ringo receives gold after the tower reveal.
# His perk follows both defender timers and precedes both decrements.
FALL = [
    (0x0430, "000007d5000005df000000000000"),
    (0x043E, "000007d5000007d5406600002e52003d000000000000"),
    (0x041D, "000005df43960000060001000000"),
    (0x041D, "000005de43960000060001000000"),
    (0x041D, "000005dd43960000060001000000"),
    (0x0433, "000005e04213c3d6000000000000"),
    (0x0433, "000005dc415957d6000000000000"),
    (0x043E, "000005df000005dfbc0000002e51017b000000000000"),
    (0x041A, "000005df00000008000000030000"),
    (0x041A, "000005df00000009000000030000"),
    (0x041A, "000005df0000000a000000030000"),
    (0x0447, "000007d3000007eb000000010000"),
    (0x0447, "000007d4000007f1000000010000"),
]
VAIN = [
    (0x0430, "000007d4000005df000000000000"),
    (0x043E, "000007d4000007d4406600002fb1003d000000000000"),
    (0x041D, "000005df42c80000060001000000"),
    (0x041D, "000005de42c80000060001000000"),
    (0x041D, "000005dd42c80000060001000000"),
    (0x0433, "000005e14213374e000000000000"),
    (0x0433, "000005e041b914a1000000000000"),
    (0x043E, "000005df000005dfbc0000002fb0017b000000000000"),
    *FALL[8:11],
    (0x0447, "000007d1000007e5000000010000"),
]


def opening():
    for seat, side in enumerate((1, 2, 2, 2, 1, 1)):
        yield 0x03F3, struct.pack(">I4xII734x", 243 if seat == 3 else 260, 1500 + seat, side)
    for template, actor in ((300, 2005), (301, 2004)):
        yield 0x03F2, struct.pack(">I4xI109xB4x", template, actor, 1)
    for prefix in ("000007d4000007d4bc00000007f100cd0001",
                   "000007d3000007d3bc00000007eb00cd0001",
                   "000007d1000007d1bc00000007e500cd0002"):
        yield 0x043F, bytes.fromhex(prefix) + bytes(20)


def preview(fall):
    rows = [*opening(),
            (0x0430, bytes.fromhex("000005dc000005df000000000000")),
            (0x0433, bytes.fromhex("000005dc41b8645e000000000000")),
            (0x0430, bytes.fromhex("000005e0000005df000000000000")),
            (0x0433, bytes.fromhex("000005e042316adf000000000000")),
            *((op, bytes.fromhex(body)) for op, body in fall)]
    return [(op, len(b) + 2, b[:46]) for op, b in rows]


class TowerEconomy(unittest.TestCase):
    def test_original_rewards_including_a_dead_attacker_and_two_dead_defenders(self):
        rows = preview(FALL)
        rows[11:11] = [(0x0430, 16, struct.pack(">II6x", 1502, 1500))]
        rows.append((0x0432, 24, struct.pack(">I18x", 1500)))
        rows.extend([(0x0430, 16, bytes.fromhex("000005e1000005dd000000000000")),
                     (0x0433, 16, bytes.fromhex("000005e14234a239000000000000"))])
        rows.extend((op, len(b) // 2 + 2, bytes.fromhex(b)) for op, b in VAIN)
        self.assertEqual(list(checked(rows)), rows)
        # A different credit can omit the perk. The tower itself can
        # unwind a ramp before the reveal.
        without = [FALL[0], (0x041C, "000007d5ffffffffbfa000000d010000000000000000"),
                   *FALL[1:7], *FALL[11:]]
        list(checked(preview(without)))

    def test_missing_reordered_or_corrupted_fields_cannot_be_paid_by_later_income(self):
        for index in range(len(FALL)):
            with self.subTest(missing=index), self.assertRaises(ValueError):
                list(checked(preview(FALL[:index] + FALL[index+1:])))
        for index in (2, 5, 8, 11):
            bad = FALL.copy()
            bad[index], bad[index+1] = bad[index+1], bad[index]
            with self.subTest(swapped=index), self.assertRaises(ValueError):
                list(checked(preview(bad)))
        for index, offset in ((1, 7), (1, 9), (1, 21), (2, 3), (2, 5), (2, 10), (5, 3),
                              (5, 13), (7, 7), (8, 11), (11, 7), (11, 11), (12, 13)):
            op, value = FALL[index]
            b = bytearray.fromhex(value)
            b[offset] ^= 1
            bad = [*FALL[:index], (op, b.hex()), *FALL[index+1:]]
            with self.subTest(index=index, offset=offset), self.assertRaises(ValueError):
                list(checked(preview(bad)))
        for extra in (FALL[2], FALL[5], FALL[7], FALL[12]):
            with self.subTest(extra=extra), self.assertRaises(ValueError):
                list(checked(preview([*FALL[:11], extra, *FALL[11:]])))

    def test_8033dd36_tower_before_respawn_on_the_expiry_tick(self):
        # Seat 1500, records 25137..25145 and the initial death timers.
        fall = [
            (0x0430, "000007d6000005dd000000000000"),
            (0x043E, "000007d6000007d6406600000d10003d000000000000"),
            (0x041D, "000005e143960000060001000000"),
            (0x041D, "000005df43960000060001000000"),
            (0x041D, "000005dd43960000060001000000"),
            (0x0433, "000005e0414cdb04000000000000"),
            (0x0433, "000005dc3fde0b60000000000000"),
            (0x0447, "000007d5000007f7000000010000"),
            (0x0432, "000005dec2a39eb83fa666663ffc28f6000000000000"),
        ]
        def timestamp(value):
            return struct.unpack(">f", struct.pack(">f", value))[0]

        when = timestamp(320.65)
        for delay in (0, 0.05, None):
            audit = TowerRewards()
            for seat in range(6):
                audit.observe(0, 0x03F3, struct.pack(">I4xII", 260, 1500 + seat, 1 + seat % 2))
            audit.observe(0, 0x03F2, struct.pack(">I4xI", 300, 2006))
            audit.observe(0, 0x043F, bytes.fromhex("000007d5000007d5bc00000007f700cd0001") + bytes(20))
            for t, actor, body in ((290.45, 1502, "000005de41f15c72000000000000"),
                                   (292.1, 1500, "000005dc41f2471c000000000000"),
                                   (302.45, 1504, "000005e041f8071c000000000000")):
                audit.observe(timestamp(t), 0x0430, struct.pack(">II6x", actor, 1501))
                audit.observe(timestamp(t), 0x0433, bytes.fromhex(body))
            for op, body in fall[:-1]:
                audit.observe(when, op, bytes.fromhex(body))
            op, body = fall[-1]
            if delay == 0:
                audit.observe(when, op, bytes.fromhex(body))
                audit.finish()
            else:
                with self.assertRaisesRegex(ValueError, "same-tick ARAL respawn"):
                    if delay:
                        audit.observe(timestamp(320.65 + delay), op, bytes.fromhex(body))
                    audit.finish()

    def test_hosted_countdown_keeps_the_initial_deadline_and_one_tick(self):
        for change in ("normal", "wrong side", "late", "reset", "wrong deadline", "respawn"):
            with self.subTest(change=change):
                audit = TowerRewards()
                for op, b in opening():
                    if change == "wrong side" and op == 0x03F2:
                        with self.assertRaisesRegex(ValueError, "declaration"):
                            audit.observe(0, op, b[:121] + b"\2" + b[122:])
                    else:
                        audit.observe(0, op, b)
                if change == "wrong side":
                    continue
                audit.observe(70, 0x0430, struct.pack(">II6x", 1504, 1503))
                audit.observe(70, 0x0433, struct.pack(">If6x", 1504, 35))
                for op, b in FALL[:5]:
                    audit.observe(80, op, bytes.fromhex(b))
                t = 80.05 if change == "late" else 80
                sec = {"reset": 35, "wrong deadline": 24.95}.get(change, 25)
                if change == "normal":
                    audit.observe(t, 0x0433, struct.pack(">If6x", 1504, sec))
                    for op, b in FALL[11:]:
                        audit.observe(80, op, bytes.fromhex(b))
                    audit.finish()
                else:
                    with self.assertRaises(ValueError):
                        if change == "respawn":
                            audit.observe(80, 0x0432, struct.pack(">I18x", 1504))
                        else:
                            audit.observe(t, 0x0433, struct.pack(">If6x", 1504, sec))
