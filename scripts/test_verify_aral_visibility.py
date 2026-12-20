"""ARAL fog fixes must leave checks on visible movement intact."""

from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest

from test_verify_wire_contract import frame, hero
from verify_wire_contract import aral_pad_reveals, verify_replay


MODE = b"*GameMode_Aral_Casual*"
# ARAL seat recording, 11.20 s. These two messages immediately follow
# registration at the hidden position declared by the 10 s checkpoint.
FIX = bytes.fromhex("000005df4169b16740881777")
GAIN = bytes.fromhex("000005df01010100000000000000")
PAD = bytes.fromhex("429d33333fe381c2c0a1eb85")


def checkpoint(
    *,
    viewer=1500,
    team=1,
    side=2,
    mode=MODE,
    scene=MODE,
    pad=PAD,
    required=1,
    mask=0,
    aux=0,
    life=0,
):
    target = bytearray(hero(250, 1503, side, 19))
    target[18:30] = pad
    struct.pack_into(">3f", target, 74, 3.5, 0.41, 0.0)
    struct.pack_into(">I", target, 330, life)
    target[713:721] = bytes([1]) * 8
    target[723] = 15
    target[714], target[722], target[730] = required, mask, aux
    return [
        (0, 10.0, 0x03E9, struct.pack(">I28x64s4xB", viewer, mode, team)),
        (0, 10.0, 0x046F, struct.pack(">64sfB", scene, 10.0, 1)),
        (0, 10.0, 0x03F3, hero(259, 1500, 1, 16)),
        (0, 10.0, 0x03F3, bytes(target)),
    ]


def movement(records):
    with TemporaryDirectory() as temp:
        path = Path(temp) / "seat.vgr"
        path.write_bytes(b"".join(frame(t, op, b) for _, t, op, b in records))
        return verify_replay(path)["metrics"]["movement"]


class AralVisibilityTests(unittest.TestCase):
    fix = (0, 11.2, 0x042E, FIX)
    gain = (0, 11.2, 0x042B, GAIN)

    def test_first_fix_after_hidden_registration_is_reported_separately(self):
        stats = movement([*checkpoint(), self.fix, self.gain])
        self.assertEqual(stats["corr_042e_total"], 1)
        self.assertEqual(stats["corr_042e_aral_reveals"], 1)
        self.assertEqual(stats["corr_042e_aral_reveal_jumps"], 1)
        (sample,) = stats["sample_aral_reveal_jumps"]
        self.assertEqual((sample["actor"], sample["dist"]), (1503, 64.67))
        self.assertEqual(stats["corr_042e_gt5u_jumps"], 0)
        self.assertEqual(stats["walk_max_opening_obs_speed"], 0)
        self.assertEqual(stats["sample_hero_042e_err1"], [])

    def test_adjacent_messages_alone_do_not_reset_visible_movement(self):
        later = (0, 12.2, 0x042E, struct.pack(">Iff", 1503, -25, 4))
        visible = (0, 12.2, 0x042B, GAIN)
        stats = movement([*checkpoint(), self.fix, self.gain, later, visible])
        self.assertEqual(stats["corr_042e_aral_reveals"], 1)
        self.assertEqual(stats["corr_042e_gt5u_jumps"], 1)
        self.assertGreater(stats["walk_max_opening_obs_speed"], 30)
        self.assertEqual([e["t"] for e in stats["sample_hero_042e_err1"]], [12.2])

    def test_viewer_and_target_can_switch_teams(self):
        # ARAL 04 #38216-38217 restore normal sight to team two.
        rows = checkpoint(team=2, side=1, pad=bytes.fromhex("c29a0f5c3fa6111ebff851ec"))
        rows[2] = 0, 10.0, 0x03F3, hero(259, 1500, 2, 16)
        target = bytearray(rows[3][3])
        struct.pack_into(">I", target, 8, 1504)
        target[722:724] = bytes([15, 0])
        rows[3] = 0, 10.0, 0x03F3, bytes(target)
        fix = (0, 11.0, 0x042E, bytes.fromhex("000005e0c18c3337bfc42e850000"))
        gain = (0, 11.0, 0x042B, bytes.fromhex("000005e002010100000000000000"))
        self.assertEqual(aral_pad_reveals([*rows, fix, gain]), {4})

    def test_order_actor_viewer_time_and_masks_are_required(self):
        wrong_actor = struct.pack(">I", 1501) + GAIN[4:]
        for rows in (
            [self.fix],
            [self.gain, self.fix],
            [self.gain, self.fix, self.gain],
            [self.fix, (0, 11.2, 0x0451, bytes(6)), self.gain],
            [self.fix, (0, 11.25, 0x042B, GAIN)],
            [self.fix, (1, 11.2, 0x042B, GAIN)],
            [self.fix, (0, 11.2, 0x042B, wrong_actor)],
            [self.fix, (0, 11.2, 0x042B, GAIN[:4] + b"\x02" + GAIN[5:])],
            [self.fix, (0, 11.2, 0x042B, GAIN[:6] + bytes(8))],
            [self.fix, (0, 11.2, 0x042B, GAIN[:6] + b"\x80" + GAIN[7:])],
            [self.fix, (0, 11.2, 0x042B, GAIN[:-1] + b"\x01")],
            [(0, 11.0, 0x03F8, struct.pack(">Bff5x", 19, 10, 2)), self.fix, self.gain],
            [
                (0, 11.0, 0x03F9, struct.pack(">BfffB", 19, 10, 0, 2, 0)),
                self.fix,
                self.gain,
            ],
            [(0, 11.0, 0x0432, struct.pack(">I18x", 1503)), self.fix, self.gain],
        ):
            with self.subTest(rows=rows):
                self.assertFalse(aral_pad_reveals([*checkpoint(), *rows]))

    def test_requires_confirmed_aral_opponent_and_hidden_pad(self):
        for changed in (
            dict(viewer=1501),
            dict(team=2),
            dict(side=1),
            dict(side=0),
            dict(required=0),
            dict(mask=1),
            dict(aux=1),
            dict(life=1),
            dict(pad=PAD[:-1] + b"\x86"),
            dict(mode=b"*GameMode_5v5_SoloBots*"),
            dict(scene=b"*GameMode_5v5_SoloBots*"),
            dict(mode=b"Blitz", scene=b"Blitz"),
        ):
            with self.subTest(changed=changed):
                stats = movement([*checkpoint(**changed), self.fix, self.gain])
                self.assertEqual(stats["corr_042e_aral_reveals"], 0)
                self.assertEqual(stats["corr_042e_gt5u_jumps"], 1)
                self.assertGreater(stats["walk_max_opening_obs_speed"], 50)
                self.assertEqual(len(stats["sample_hero_042e_err1"]), 1)

    def test_original_padded_pair_needs_a_new_hidden_registration(self):
        # ARAL 07 #12312-12313, actor 1501. The original player stream
        # also contains earlier corrections while the actor is hidden.
        fix = (0, 99.664, 0x042E, bytes.fromhex("000005ddbf660e1c40a7f70e0000"))
        gain = (0, 99.664, 0x042B, bytes.fromhex("000005dd01010100000000000000"))
        rows = checkpoint(pad=bytes.fromhex("429f51ec3fe381c2bf68f5c3"))
        target = bytearray(rows[-1][3])
        struct.pack_into(">I", target, 8, 1501)
        rows[-1] = 0, 99.0, 0x03F3, bytes(target)
        self.assertEqual(aral_pad_reveals([*rows, fix, gain]), {4})
        hidden_update = (0, 99.5, 0x042E, fix[-1])
        self.assertFalse(aral_pad_reveals([*rows, hidden_update, fix, gain]))
