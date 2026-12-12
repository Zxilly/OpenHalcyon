import struct
import unittest

from verify_hero_shots import (
    Hero,
    OP_FIRE_PROJ,
    OP_HERO_SPAWN,
    OP_PLAY_TGT_ABILITY,
    audit,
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
                struct.pack(">IIIHBBB5x", 11, 0x4A1DB8D6, 0, 64, 19, 19, 16),
            ),
        ]
        result = audit(events, aral=True)
        self.assertFalse(result.pairs)
        self.assertFalse(result.issues)
