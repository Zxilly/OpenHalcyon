import unittest

from verify_wire_contract import turret_already_at_cap


class TurretRampTests(unittest.TestCase):
    def test_shield_absorbs_first_two_projectiles_before_health_changes(self):
        # Alpha facing tower 2051 in the seeded Rise roster.
        shots = [(1230.75, 12591), (1231.75, 12592), (1234.35, 12593)]
        shield = [(1230.0, 740.0), (1234.0, 290.75), (1234.15, 152.64)]
        self.assertTrue(turret_already_at_cap(1234.55, shots, [1229.55], shield))
        for launches, resets, values in [
            (shots[1:], [], shield),
            ([shots[0], shots[0], shots[2]], [], shield),
            (shots, [1232.0], shield),
            (shots, [], []),
            (shots, [], shield[:1]),
            (shots, [], [(1230.0, 740.0), (1235.0, 290.75)]),
            ([(1228.0, 12591), *shots[1:]], [], shield),
        ]:
            self.assertFalse(turret_already_at_cap(1234.55, launches, resets, values))
