from pathlib import Path
import struct
import sys
import unittest

if __package__:
    sys.path.insert(0, str(Path(__file__).resolve().parent))

from wire_landings import BLADE_REACH, ISHTAR, LandingEvidence


class LivingBladeTests(unittest.TestCase):
    """Late releases Rise, 747.75 s: a blade ordered by A lands five ticks later."""

    def confirms(self, template=ISHTAR, selector=0, speed=24.0, along=7.5,
                 aside=0.0, definition=205, hit=5, end=7, flag=1, ends=1, school=1):
        def at(tick):
            return (14955 + tick) / 20

        evidence = LandingEvidence({1505: {"template": template}}, lambda t: round(t * 20), 20)
        evidence.cast(1505, at(0), selector)
        evidence.sweep(1505, at(0), struct.pack(
            ">II8fHBB", 0x21C3, 0, 10, 0.5, 4, 1, 0, 1, 0, speed, definition, 21, 21))
        evidence.hit(1505, 1504, at(hit), 10, school, (10 + along, 4 + aside))
        for _ in range(ends):
            evidence.detonate(0x21C3, at(end), struct.pack(">I3fB", 0x21C3, 18.4, 0.5, 4, flag))
        return evidence.confirms(1505, 1504, at(hit), 95, school)

    def test_only_first_contact_confirms_the_blade(self):
        self.assertTrue(self.confirms())
        for change in [
            dict(template=276), dict(selector=1), dict(speed=20.0), dict(flag=2), dict(ends=0),
            dict(ends=2), dict(end=4), dict(hit=0), dict(school=0),
            dict(definition=206), dict(aside=BLADE_REACH + 0.01),
            dict(along=6.0),  # Already swept on an earlier tick.
            dict(along=9.0),  # Not reached yet.
        ]:
            with self.subTest(change=change):
                self.assertFalse(self.confirms(**change))


if __name__ == "__main__":
    unittest.main()
