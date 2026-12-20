"""Independent wire observations for Solo Rise and ARAL combat counters."""

from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest

from hero_event_report import aral_events, vgr_events
from test_hero_event_report import Preview, frame, preview, write_preview
from verify_combat_counters import check


SCENE = (0x046F, b"*GameMode_5v5_SoloBots*".ljust(69, b"\0"))


def hero(actor, template=397, creeps=0):
    body = bytearray(746)
    struct.pack_into(">III", body, 0, template, 0, actor)
    struct.pack_into(">f", body, 310, creeps)
    return 0x03F3, bytes(body)


def counter(actor, resource, amount=1, mode=0, flags=(1, 0)):
    return 0x041D, struct.pack(">IfBBBB2x", actor, amount, resource, mode, *flags)


def attribute(actor, stat, source=0xFFFFFFFF):
    return 0x041C, struct.pack(">IIfB9x", actor, source, 1, stat)


def death(victim, source):
    return 0x0430, struct.pack(">II6x", victim, source)


def credited(victim, killer, *resets):
    return [
        death(victim, killer),
        attribute(victim, 42),
        counter(victim, 10),
        *resets,
        counter(killer, 6, 375),
        attribute(killer, 41),
        counter(killer, 9),
    ]


def solo(*rows):
    return check([SCENE, hero(1500), hero(1501), *rows], aral=False)


class CombatCounterTests(unittest.TestCase):
    def test_credited_death_binds_victim_and_direct_hero_finisher(self):
        # Even a balanced payment and streak pair must refer to the
        # correct 0430. A turret may finish on behalf of another player.
        rows = credited(1500, 1501)
        for source in (1501, 2009):
            self.assertFalse(solo(death(1500, source), *rows[1:]).issues)
        for bad, reason in (
            ([death(1502, 1501), *rows[1:]], "incorrect death victim"),
            ([death(1500, 1502), *rows[1:]], "incorrect hero kill credit"),
            ([*rows[:2], *rows[1:]], "duplicate death credit"),
            ([*rows, *rows[3:]], "duplicate kill credit"),
            ([*rows[:2], counter(1502, 13)], "missing hero kill credit"),
            ([*rows[1:]], "incorrect death victim"),
            ([death(1500, 2009), *credited(1500, 1500)[1:]], "self kill credit"),
        ):
            with self.subTest(reason=reason):
                self.assertIn(reason, solo(hero(1502), *bad).issues)
        for position in (1, 4):
            for offset in (8, 13, 14, 15):
                mutation = list(rows)
                op, body = mutation[position]
                altered = bytearray(body)
                altered[offset] ^= 1
                mutation[position] = op, altered
                self.assertIn("invalid hero score increment", solo(*mutation).issues)

    def test_aral_tower_finish_credits_hero_and_splits_assists(self):
        # ff8a37e1 #9434 counter bodies, with a tower as the final
        # damage source as in #15741. Kill credit belongs to actor 1505.
        records = [
            death(1500, 2007),
            (0x41C, bytes.fromhex("000005dcffffffff3f8000002a000000000000000000")),
            (0x41D, bytes.fromhex("000005dc3f8000000a0001000000")),
            (0x41D, bytes.fromhex("000005e143bb8000060001000000")),
            (0x41C, bytes.fromhex("000005e1ffffffff3f80000029000000000000000000")),
            (0x41D, bytes.fromhex("000005e13f800000090001000000")),
            (0x41D, bytes.fromhex("000005e042bb8000060001000000")),
            (0x41D, bytes.fromhex("000005e03f8000000b0001000000")),
            (0x41D, bytes.fromhex("000005e03f0000000c0001000000")),
            (0x41D, bytes.fromhex("000005de42bb8000060001000000")),
            (0x41D, bytes.fromhex("000005de3f8000000b0001000000")),
            (0x41D, bytes.fromhex("000005de3f0000000c0001000000")),
        ]
        with TemporaryDirectory() as directory:
            path = Path(directory) / "aral.jsonl"
            entries = preview(397)[:7]
            for op, body in records:
                entries.append(Preview.encode(len(entries), op, body))
            write_preview(path, entries)
            result = check(aral_events(path), aral=True)
            self.assertEqual(result.issues, {})
            self.assertEqual(result.assisted_kills, {(0.5, 0.5): 1})
            self.assertEqual((result.kill_payments, result.assist_payments), (1, 2))
            self.assertEqual(result.modes, {(0, 1, 0): 6})
            write_preview(path, entries[:-2])
            self.assertIn(
                "ARAL assist split", check(aral_events(path), aral=True).issues
            )

    def test_solo_vgr_redeclaration_and_nonhero_sources(self):
        records = [
            SCENE,
            hero(1500),
            hero(1501),
            counter(1500, 14),
            counter(1500, 15),
            counter(1501, 13),
            death(1500, 2009),
            attribute(1500, 42),
            SCENE,
            hero(1500, creeps=1),
            hero(1501),
            death(1500, 2009),  # corpse at a checkpoint
            attribute(1500, 41, 8400),
            counter(8000, 12, 42, 1, (0, 0)),
            counter(1500, 6, -300, flags=(0, 0)),
            *credited(1500, 1501, counter(1500, 15, 0, 1)),
        ]
        with TemporaryDirectory() as directory:
            path = Path(directory) / "00000000.vgr"
            path.write_bytes(b"".join(frame(*row) for row in records))
            result = check(vgr_events(path), aral=False)
        self.assertEqual(result.issues, {})
        self.assertEqual(result.confirmed_resets, 1)
        self.assertEqual(result.modes, {(0, 1, 0): 5, (1, 1, 0): 1})

    def test_missing_delayed_credit_is_detected_even_after_earlier_last_hit(self):
        reset = counter(1500, 15, 0, 1)
        rows = [counter(1500, 14), counter(1500, 15), *credited(1500, 1501, reset)]
        # Reproduces easy23's absent posthumous credit. An unchanged
        # declaration cannot stand in for a missing R14/R15 pair.
        for creeps, failures in [(1, 1), (2, 0)]:
            result = solo(
                *rows, SCENE, hero(1500, creeps=creeps), *credited(1500, 1501, reset)
            )
            self.assertEqual(result.issues["reset without prior increase"], failures)
        result = solo(
            *rows, counter(1500, 14), counter(1500, 15), *credited(1500, 1501, reset)
        )
        self.assertEqual(result.issues, {})
        self.assertEqual(result.confirmed_resets, 2)

    def test_wrong_actor_missing_pair_mode_flags_padding_and_value_fail(self):
        last_hit = counter(1500, 14)
        for rows, reason in [
            ([last_hit], "missing counter pair"),
            ([last_hit, counter(1501, 15)], "incorrect counter pair"),
            ([counter(1500, 15)], "unpaired streak"),
            ([counter(1500, 13, mode=1)], "invalid absolute counter"),
            ([counter(1500, 13, flags=(0, 0))], "flags or padding"),
            ([counter(1500, 13, flags=(1, 1))], "flags or padding"),
            ([(0x041D, counter(1500, 13)[1][:-1] + b"\x01")], "flags or padding"),
            ([counter(1500, 13, amount=0.5)], "invalid increment"),
            ([counter(1500, 13, mode=2)], "invalid increment"),
            ([counter(1500, 10)], "incorrect victim increment"),
            ([counter(1500, 9)], "incorrect killer increment"),
            ([*credited(1500, 1501)[:-1]], "incomplete credited kill"),
        ]:
            with self.subTest(reason=reason):
                self.assertIn(reason, solo(*rows).issues)

    def test_resets_follow_credit_and_assist_shares_stay_per_kill(self):
        rows = [
            hero(1500),
            hero(1501),
            hero(1502),
            *credited(1500, 1501),
            counter(1502, 6, 187.5),
            counter(1502, 11),
            counter(1502, 12),
            *credited(1501, 1500, counter(1501, 9, 0, 1)),
            counter(1500, 10, 0, 1),
            counter(1502, 6, 187.5),
            counter(1502, 11),
            counter(1502, 12),
        ]
        result = check(rows, aral=True)
        self.assertEqual(result.issues, {})
        self.assertEqual(result.assisted_kills, {(1.0,): 2})
        rows[-4] = counter(1501, 10, 0, 1)
        self.assertIn("incorrect killer reset", check(rows, aral=True).issues)

    def test_kill_and_assist_require_the_actual_payee_and_share(self):
        rows = credited(1500, 1501)
        for bad in [
            counter(1501, 6, 3, flags=(0, 0)),
            counter(1501, 6, 35, flags=(0, 0)),
            counter(1500, 6, 375),
            counter(1501, 6, -375),
        ]:
            self.assertIn(
                "missing preceding kill gold", solo(*rows[:-3], bad, *rows[-2:]).issues
            )
        for bad in [counter(1502, 6, 187), counter(1500, 6, 187.5)]:
            entries = [
                hero(1500),
                hero(1501),
                hero(1502),
                *rows,
                bad,
                counter(1502, 11),
                counter(1502, 12),
            ]
            self.assertIn("wrong ARAL assist gold", check(entries, aral=True).issues)

    def test_rise_checks_entire_pool_for_three_or_four_distinct_helpers(self):
        for count, amount, weight in (
            (2, 93.75, 0.5),
            (3, 62.5, 1 / 3),
            (4, 46.875, 0.25),
        ):
            with self.subTest(count=count):
                rows = [hero(i) for i in range(1502, 1502 + count)]
                rows.extend(credited(1500, 1501))
                for payee in range(1502, 1502 + count):
                    rows.extend(
                        (
                            counter(payee, 6, amount),
                            counter(payee, 11),
                            counter(payee, 12, weight),
                        )
                    )
                result = solo(*rows)
                self.assertEqual(result.issues, {})
                self.assertEqual(result.assist_payments, count)
                self.assertIn("Rise assist split", solo(*rows[:-3]).issues)
                duplicate = [*rows[:-3], *rows[-6:-3]]
                self.assertIn("incorrect assistant", solo(*duplicate).issues)
                rows[-3] = counter(payee, 6, amount + 0.01)
                self.assertIn("wrong Rise assist gold", solo(*rows).issues)

    def test_missing_required_resets_are_not_hidden_by_the_next_kill(self):
        rows = [
            *credited(1500, 1501),
            *credited(1501, 1500),
        ]
        issues = solo(*rows).issues
        self.assertIn("missing victim reset", issues)
        self.assertIn("missing killer reset", issues)
        # A late declaration with past creep score provides no such proof.
        result = solo(hero(1500, creeps=8), *credited(1500, 1501))
        self.assertEqual(result.issues, {})
        result = solo(
            hero(1500, creeps=8), *credited(1500, 1501, counter(1500, 15, 0, 1))
        )
        self.assertEqual(result.issues, {})
        self.assertEqual(result.confirmed_resets, 0)

    def test_unsupported_scene_bad_width_or_missing_evidence_is_not_a_pass(self):
        for rows in [
            [(0x046F, b"*GameMode_Blitz*"), hero(1500), counter(1500, 13)],
            [SCENE, hero(1500), hero(1500, template=925), counter(1500, 13)],
            [SCENE, hero(1500), (0x041C, attribute(1500, 42)[1][:-1])],
            [SCENE, hero(1500), (0x041D, counter(1500, 13)[1][:-1])],
            [SCENE, hero(1500), counter(1500, 6)],
        ]:
            with self.assertRaises(ValueError):
                check(rows, aral=False)


if __name__ == "__main__":
    unittest.main()
