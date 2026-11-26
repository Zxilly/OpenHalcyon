import struct
import unittest

from audit_six_seat_observers import Frame, Opcode
from compare_six_seat_health import ACTOR_DEATH, ENTITY_SPAWN, entity_declarations, inspect_stream


class HealthLedgerTests(unittest.TestCase):
    def test_supported_projection_and_life_event_with_cross_observer_source(self):
        hero, minion = 1501, 2000
        spawn = bytearray(746)
        struct.pack_into(">IIII", spawn, 0, 1, 0, hero, 1)
        struct.pack_into(">fffff", spawn, 42, 200.0, 200.0, 0.0, 0.0, 0.0)
        unit = bytearray(122)
        struct.pack_into(">III", unit, 0, 289, 0xEB39CE55, minion)
        unit[120:122] = bytes([4, 2])
        frames = [
            Frame(0, Opcode.HERO_SPAWN, bytes(spawn), 90),
            Frame(1, Opcode.HEALTH_IMPACT, struct.pack(">IIfHBB", hero, minion, -20, 5, 4, 0), 110),
            Frame(2, Opcode.MODIFY_RESOURCE, struct.pack(">IfBBBB", hero, 3, 0, 0, 0, 0), 120),
            Frame(3, ACTOR_DEATH, struct.pack(">II", hero, minion), 130),
        ]
        witness = Frame(0, ENTITY_SPAWN, bytes(unit), 105)
        declarations = entity_declarations({0: frames, 5: [witness]})
        roles = {hero: {"plan_seat": 1, "hero": "Gwen", "team": 0}}
        events = inspect_stream(frames, roles, 100, 0, declarations)["hero_events"][1]
        self.assertEqual([e["hp_after"] for e in events], [200, 180, 183, 0])
        self.assertEqual(events[1]["source"]["observer"], 5)
        self.assertEqual(events[3]["source"]["kind"], "lane_minion")
        self.assertEqual((events[1]["presentation"], events[1]["school"], events[1]["flags"]), (5, 4, 0))
        events = inspect_stream(frames, roles, 100, 0, {})["hero_events"][1]
        self.assertEqual(events[1]["source"]["kind"], "undeclared_in_six_streams_before_event")

    def test_missing_spawn_and_shielded_impacts_do_not_invent_hp(self):
        hero = 1500
        roles = {hero: {"plan_seat": 0, "hero": "Ringo", "team": 0}}
        frames = [
            Frame(0, Opcode.HEALTH_IMPACT, struct.pack(">IIfHBB", hero, 0, -20, 5, 4, 0), 100),
            Frame(1, Opcode.MODIFY_RESOURCE, struct.pack(">IfBBBB", hero, 80, 0, 1, 0, 0), 110),
            Frame(2, Opcode.MODIFY_RESOURCE, struct.pack(">IfBBBB", hero, 10, 4, 1, 0, 0), 120),
            Frame(3, Opcode.HEALTH_IMPACT, struct.pack(">IIfHBB", hero, 0, -20, 5, 4, 0), 130),
        ]
        events = inspect_stream(frames, roles, 100, 0, {})["hero_events"][0]
        self.assertEqual([e["hp_after"] for e in events], [None, 80, 80, None])
        self.assertEqual(events[0]["source"]["kind"], "no_actor_bound")


if __name__ == "__main__":
    unittest.main()
