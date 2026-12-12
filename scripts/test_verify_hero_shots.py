import hashlib
import json
from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest

from verify_hero_shots import (
    Hero,
    OP_FIRE_PROJ,
    OP_HERO_SPAWN,
    OP_LEVEL_UP,
    OP_MODIFY_COOLDOWN,
    OP_MOD_RES,
    OP_PLAY_TGT_ABILITY,
    audit,
    audit_live_aral,
)


def hero(template, actor, slot=None, skin=0):
    body = bytearray(46 if slot is None else 746)
    struct.pack_into(">III", body, 0, template, skin, actor)
    if slot is not None:
        body[745] = slot
    return OP_HERO_SPAWN, body


def play(actor, target, selector):
    return OP_PLAY_TGT_ABILITY, struct.pack(">IIB5x", actor, target, selector)


class HeroShots(unittest.TestCase):
    def test_local_lyra_requires_exact_pre_debit_evidence_for_partial_payment(self):
        # suite37, ff8a37e1 records 14136, 14150 and 14256..14258. The
        # simulated pre-debit f32 is a separate input from the wire amount.
        events = [
            (0x046F, b""),
            hero(269, 1502, 18),
            *[(OP_LEVEL_UP, struct.pack(">II6x", 1502, 1))] * 3,
            play(1502, 0x091C, 9),
            (
                OP_FIRE_PROJ,
                bytes.fromhex("0000759a4a1db8d600000000003f12121a0000000000"),
            ),
            (OP_MOD_RES, bytes.fromhex("000005dec1886b58020001000000")),
            (
                OP_FIRE_PROJ,
                bytes.fromhex("0000759b4a1db8d600000000004012121a0000000000"),
            ),
            (OP_MODIFY_COOLDOWN, bytes.fromhex("000005ded60c580b3f8036b50100")),
        ]
        with TemporaryDirectory() as tmp:
            replay = Path(tmp) / "live.vgr"
            witness = replay.with_name("lyra-energy.json")

            def write_replay(stream):
                replay.write_bytes(
                    b"".join(
                        struct.pack(">fIH", i / 20, len(b) + 2, op) + b
                        for i, (op, b) in enumerate(stream)
                    )
                )

            shot = {
                "record": 9,
                "actor": 1502,
                "projectile": 0x759B,
                "energy_bits": 0x41886B58,
            }

            def write_evidence(*shots):
                witness.write_text(
                    json.dumps(
                        {
                            "live_sha256": hashlib.sha256(
                                replay.read_bytes()
                            ).hexdigest(),
                            "shots": shots,
                        }
                    ),
                    encoding="utf-8",
                )

            write_replay(events)
            mismatch = {"Lyra energy cost at level": 1}
            self.assertEqual(audit_live_aral(replay).issues, mismatch)
            write_evidence(shot)
            result = audit_live_aral(replay)
            self.assertFalse(result.issues)
            self.assertEqual(result.extra["Lyra balance-limited debit"], 1)
            self.assertEqual(audit(events, aral=True).issues, mismatch)
            for bits in (0x41886B57, 0x41886B59, 0x43000000):
                write_evidence(dict(shot, energy_bits=bits))
                self.assertEqual(audit_live_aral(replay).issues, mismatch)
            for row in (
                dict(shot, record=8),
                dict(shot, actor=1501),
                dict(shot, projectile=0x759A),
                dict(shot, energy_bits=0x7FC00000),
            ):
                write_evidence(row)
                with self.assertRaises(ValueError):
                    audit_live_aral(replay)
            write_evidence(shot, shot)
            with self.assertRaises(ValueError):
                audit_live_aral(replay)
            write_evidence(shot)
            write_replay(events[:7] + events[8:])
            with self.assertRaisesRegex(ValueError, "does not match"):
                audit_live_aral(replay)
            write_evidence(dict(shot, record=8))
            self.assertEqual(
                audit_live_aral(replay).issues, {"missing Lyra energy debit": 1}
            )
            write_evidence(dict(shot, record=8, energy_bits=0))
            self.assertFalse(audit_live_aral(replay).issues)

    def test_lyra_heavy_reuses_target_and_requires_energy_and_timer(self):
        # ff8a37e1. The heavy follows a primary without a second 0415.
        events = [
            hero(269, 1502),
            hero(273, 1500),
            play(1502, 1500, 9),
            (
                OP_FIRE_PROJ,
                bytes.fromhex("000013644a1db8d600000000003f1212100000000000"),
            ),
            (OP_MOD_RES, bytes.fromhex("000005dec182cccd020001000000")),
            (
                OP_FIRE_PROJ,
                bytes.fromhex("000013754a1db8d60000000000401212100000000000"),
            ),
            (OP_MODIFY_COOLDOWN, struct.pack(">IIfBB", 1502, 0xD60C580B, 1.0, 1, 0)),
        ]
        result = audit(events, aral=True)
        self.assertFalse(result.issues)
        self.assertEqual(result.extra, {"Lyra heavy": 1, "Lyra energy debit": 1})
        level = OP_LEVEL_UP, struct.pack(">I10x", 1502)
        self.assertEqual(
            audit([events[0], level, *events[1:]], aral=True).issues,
            {"Lyra energy cost at level": 1},
        )
        self.assertEqual(
            audit(events[:-1], aral=True).issues, {"Lyra follow-up cooldown": 1}
        )
        self.assertEqual(
            audit(events[:4] + events[5:], aral=True).issues,
            {"missing Lyra energy debit": 1},
        )
        events[5] = (
            OP_FIRE_PROJ,
            bytes.fromhex("000013754a1db8d60000000000401212110000000000"),
        )
        self.assertEqual(
            audit(events, aral=True).issues, {"Lyra follow-up muzzle or target": 1}
        )

    def test_ringo_split_precedes_a_distinct_twirling_target(self):
        def primary(missile, target):
            return OP_FIRE_PROJ, struct.pack(
                ">IIIHBBB5x", missile, 0x0BA95D6B, 0, 91, 21, 21, target
            )

        split = [
            hero(243, 1505),
            hero(269, 1500),
            play(1505, 1500, 8),
            (
                OP_FIRE_PROJ,
                struct.pack(">IIIHBBB5x", 5000, 0x3E3270A0, 0, 89, 21, 21, 17),
            ),
        ]
        result = audit([*split, primary(5001, 16)], aral=True)
        self.assertFalse(result.issues)
        self.assertEqual(result.extra, {"Ringo split": 1, "Ringo 0415/8 -> 040D/91": 1})
        for bad in (primary(5002, 16), primary(5001, 17)):
            self.assertEqual(
                audit([*split, bad], aral=True).issues,
                {"Ringo split order or target": 1},
            )
        self.assertEqual(audit(split, aral=True).issues, {"missing Ringo primary": 1})
        self.assertEqual(
            audit([*split, (0x042E, b""), primary(5001, 16)], aral=True).issues,
            {"missing Ringo primary": 1},
        )

    def test_real_charged_shot_and_alternate_cannot_exchange_operands(self):
        # 8033dd36 records 13317, 13324, 13388, 13392.
        alt = (
            OP_FIRE_PROJ,
            bytes.fromhex("00001639bf31a0f80000000000bd1313100000000000"),
        )
        full = (
            OP_FIRE_PROJ,
            bytes.fromhex("0000164340efdd570000000000c01313100000000000"),
        )
        events = [
            hero(436, 1503),
            hero(915, 1500),
            play(1503, 1500, 12),
            alt,
            play(1503, 1500, 9),
            full,
        ]
        result = audit(events, aral=True)
        self.assertEqual(result.pairs, {(Hero.YLVA, 9): 1, (Hero.YLVA, 12): 1})
        self.assertFalse(result.issues)
        events[3], events[5] = full, alt
        self.assertEqual(audit(events, aral=True).issues, {"selector or projectile": 2})

    def test_vgr_slots_overrides_and_duplicate_detection(self):
        shot = (
            OP_FIRE_PROJ,
            struct.pack(">IIIHBBB5x", 30000, 0x3E3270A0, 0, 123, 22, 22, 17),
        )
        events = [
            hero(273, 1500, 22),
            hero(436, 1502, 17),
            play(1500, 1502, 12),  # cancelled
            play(1500, 1502, 10),
            shot,
            shot,
            play(1500, 1504, 10),
            shot,
        ]
        result = audit(events)
        self.assertEqual(result.pairs, {(Hero.IDRIS, 10): 1})
        self.assertEqual(result.issues, {"unpaired launch": 1, "wrong hero target": 1})

    def test_skin_specific_scope_and_nonbasic_shots(self):
        events = [
            hero(285, 1502, skin=0x01DF88F9),
            hero(269, 1503),
            (
                OP_FIRE_PROJ,
                struct.pack(">IIIHBBB5x", 10, 0x6B4D121E, 0, 16, 18, 18, 16),
            ),
            (
                OP_FIRE_PROJ,
                struct.pack(">IIIHBBB5x", 11, 0x3E3270A0, 0, 36, 19, 19, 16),
            ),
        ]
        result = audit(events, aral=True)
        self.assertFalse(result.pairs)
        self.assertFalse(result.issues)
