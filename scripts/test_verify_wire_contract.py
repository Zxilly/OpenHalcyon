from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from verify_wire_contract import BlitzBoosts, HERO_TEMPLATE_NAMES, verify_replay


def hero(template, actor, team, slot):
    body = bytearray(750)
    struct.pack_into(">IIII", body, 0, template, 0, actor, team)
    body[745] = slot
    return bytes(body)


def ranged_bonus_replay(flight_ms=None, detonation_id=2315):
    # Skaarf's Spitfire can land in the same frame as a new basic attack.
    # Use the observed times so serialization reproduces the f32 boundary.
    launch = 295.80
    records = [
        (290.0, 0x03F3, hero(255, 1504, 1, 21)),
        (290.0, 0x03F3, hero(259, 1503, 2, 20)),
    ]
    if flight_ms is not None:
        fired = launch - flight_ms / 1000
        records.extend(
            [
                (fired - 0.1, 0x0416, struct.pack(">I3fB", 1504, 26.7, 0, 5.97, 0)),
                (fired, 0x040F, struct.pack(">I36xHBB", 2315, 104, 21, 21)),
            ]
        )
    records.extend(
        [
            (launch, 0x0415, struct.pack(">IIB", 1504, 1503, 10)),
            (launch, 0x040D, struct.pack(">I8xH3B5x", 30260, 104, 21, 21, 20)),
            (launch, 0x041E, struct.pack(">IIfHB7x", 1503, 1504, -400.227, 10, 1)),
        ]
    )
    if flight_ms is not None:
        records.append(
            (launch, 0x0410, struct.pack(">I3fB", detonation_id, 25.56, 0.5, 5.93, 1))
        )
    records.append(
        (launch + 0.2, 0x041E, struct.pack(">IIfHB7x", 1503, 1504, -54.316, 5, 0))
    )
    return b"".join(
        struct.pack(">fIH", seconds, len(body) + 2, opcode) + body
        for seconds, opcode, body in records
    )


def frame(t, op, body):
    return struct.pack(">fIH", t, len(body) + 2, op) + body


class ChargeTests(unittest.TestCase):
    def test_repeated_sets_are_per_owner_and_slot_and_keep_the_rate_warning(self):
        data = frame(0, 0x03F3, hero(265, 1500, 1, 14))
        for tick, fields in enumerate(
            [
                (1500, 4, 1, 1),
                (1501, 4, 1, 1),
                (1500, 1, 1, 1),
                (1500, 4, 1, 1),
                (1500, 4, 2, 1),
                (1500, 4, 1, 1),
                (1500, 4, 1, 0),
                (1500, 4, 1, 1),
            ],
            1,
        ):
            data += frame(tick, 0x0429, struct.pack(">IIIBx", *fields))
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "charges.vgr"
            path.write_bytes(data)
            result = verify_replay(path)
        by_owner = result["metrics"]["combat"]["charges_0429_by_owner"]
        self.assertEqual([item["repeated"] for item in by_owner], [0, 1, 0])
        self.assertEqual(by_owner[1]["increases"], 1)
        self.assertEqual(by_owner[1]["decreases"], 1)
        self.assertFalse(result["checks"]["charges_0429_no_spam"]["pass"])


class AttackRevealCheckpointTests(unittest.TestCase):
    @staticmethod
    def effect(
        t,
        instance,
        *,
        actor=1515,
        source=None,
        definition=61,
        duration=0x4066,
        extended=False,
        padded=False,
    ):
        body = struct.pack(
            ">IIHIH",
            actor,
            actor if source is None else source,
            duration,
            instance,
            definition,
        )
        if extended:
            body += struct.pack(">H4I", 1, 0, 0, 0, 0)
        if padded:
            body += bytes(4 if extended else 6)
        return frame(t, 0x043F if extended else 0x043E, body)

    def audit(self, live, restored, *, after=b"", closed=True):
        first = frame(35, 0x03F3, hero(440, 1515, 1, 14)) + live
        second = frame(40, 0x046F, bytes(69)) + frame(
            40, 0x03F3, hero(440, 1515, 1, 14)
        )
        second += restored
        if closed:
            second += frame(40, 0x0470, b"\0")
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "0.vgr").write_bytes(first)
            (root / "1.vgr").write_bytes(second + after)
            return verify_replay(root)["checks"]["checkpoint_attack_reveals_unique"]

    def test_each_visibility_definition_has_one_instance_per_checkpoint(self):
        # c65272bb, actor 1515: 35.020..39.644s, both first IDs survive at 40.032s.
        for extended in (True, False):
            for definition, first, last in ((61, 8741, 8935), (66, 8768, 8936)):
                with self.subTest(extended=extended, definition=definition):
                    live = b"".join(
                        self.effect(t, i, definition=definition, padded=extended)
                        for t, i in ((35.76, first), (37.59, first + 80), (39.64, last))
                    )
                    restored = self.effect(
                        40,
                        first,
                        definition=definition,
                        duration=0x3F3F,
                        extended=extended,
                    )
                    final = self.effect(
                        40,
                        last,
                        definition=definition,
                        duration=0x3F3F,
                        extended=extended,
                    )
                    good = self.audit(live, restored, after=final)
                    self.assertTrue(good["pass"])
                    self.assertIn("0/1", good["value"])
                    for duplicate in (restored, final):
                        bad = self.audit(live, restored + duplicate)
                        self.assertFalse(bad["pass"])
                        self.assertIn("1/2", bad["value"])
                        self.assertIn("1515", bad["value"])
                    self.assertTrue(
                        self.audit(live, restored + final, closed=False)["pass"]
                    )

    def test_only_prior_compact_attack_reveals_establish_provenance(self):
        live = (
            self.effect(39, 1)
            + self.effect(39, 2, definition=66)
            + self.effect(39, 3, duration=0x4400)
            + self.effect(39, 4, definition=66, duration=0xBC00)
            + self.effect(39, 5, source=1516)
            + self.effect(39, 6, actor=1516)
            + self.effect(39, 7, extended=True)
        )
        restored = b"".join(
            self.effect(40, i, duration=0x3C00, extended=True, **fields)
            for i, fields in (
                (1, {}),
                (2, {"definition": 66}),
                (3, {}),
                (4, {"definition": 66}),
                (5, {"source": 1516}),
                (6, {"actor": 1516}),
                (7, {}),
                (8, {}),
            )
        )
        result = self.audit(live, restored)
        self.assertTrue(result["pass"])
        self.assertIn("0/3", result["value"])

    def test_cancelled_reassigned_or_modified_instances_are_not_evidence(self):
        previous = self.effect(39, 1) + self.effect(39, 2)
        restored = self.effect(40, 1, duration=0x3C00) + self.effect(
            40, 2, duration=0x3C00
        )
        for reset in (
            frame(39.5, 0x0445, struct.pack(">II6x", 1515, 2)),
            frame(39.5, 0x0446, struct.pack(">II6x", 1515, 2)),
            frame(39.5, 0x0441, struct.pack(">IIf", 1515, 2, 1.5)),
            self.effect(39.5, 2, duration=0x4400),
            self.effect(39.5, 2, definition=66),
        ):
            with self.subTest(reset=reset):
                check = self.audit(previous + reset, restored)
                self.assertTrue(check["pass"])
                self.assertIn("0/1", check["value"])


class CombatChildTests(unittest.TestCase):
    def test_skin_check_covers_the_full_child_catalog(self):
        import re
        from verify_wire_contract import COMBAT_CHILD_AND_PET_TEMPLATES

        source = (
            Path(__file__).resolve().parents[1] / "crates/data/src/ability_profiles.rs"
        )
        enum = (
            source.read_text(encoding="utf-8")
            .split("pub enum CombatChildTemplate {", 1)[1]
            .split("}", 1)[0]
        )
        ids = {int(raw) for raw in re.findall(r"(?m)^\s*\w+\s*=\s*(\d+),", enum)}
        self.assertEqual(COMBAT_CHILD_AND_PET_TEMPLATES, ids)
        data = frame(0, 0x03F3, hero(413, 1500, 1, 14))
        for i, template in enumerate(sorted(ids)):
            data += frame(
                1, 0x03F2, struct.pack(">III104xB5x", template, 0, 40000 + i, 200 + i)
            )
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "children.vgr"
            path.write_bytes(data)
            result = verify_replay(path)
        check = result["checks"]["combat_child_and_pet_skin_nonzero"]
        self.assertFalse(check["pass"])
        self.assertTrue(check["value"].startswith(f"{len(ids)}/{len(ids)} "))


class WarhawkTests(unittest.TestCase):
    def audit(
        self,
        *,
        contact=2210,
        slot=22,
        template=916,
        effect=201,
        x=7.0,
        target=1500,
        delay=0.5,
        second=-7.45,
    ):
        # A delayed impact is written before the detonation in the same tick.
        # Burns carry the target and source but no copy of the missile ID.
        def damage(t, victim, amount):
            return frame(
                t, 0x041E, struct.pack(">IIfHB7x", victim, 1505, amount, 10, 1)
            )

        data = (
            frame(29, 0x03F3, hero(439, 1500, 1, 17))
            + frame(29, 0x03F3, hero(template, 1505, 2, 22))
            + frame(
                30,
                0x040E,
                struct.pack(
                    ">II4fHBB", 2210, 0x11A1FF52, 7, 0, 3, 2.8, effect, slot, slot
                ),
            )
            + damage(30.8, target, -395.3)
            + frame(30.8, 0x0410, struct.pack(">I3fB", contact, x, 0.5, 3, 1))
            + damage(30.8 + delay, 1500, -7.45)
            + damage(31.8, 1500, second)
        )
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "barrage.vgr"
            path.write_bytes(data)
            return verify_replay(path)["metrics"]["combat"]

    def test_repeated_burn_matches_only_a_confirmed_player_impact(self):
        result = self.audit()
        self.assertEqual(result["warhawk_confirmed_player_hits"], 3)
        self.assertEqual(result["orphan_player_dmg_count"], 0)
        for changed in (
            dict(contact=2211),
            dict(slot=17),
            dict(template=265),
            dict(effect=110),
            dict(x=8),
            dict(target=1501),
        ):
            with self.subTest(changed=changed):
                result = self.audit(**changed)
                self.assertEqual(result["warhawk_confirmed_player_hits"], 0)
                self.assertGreater(result["orphan_player_dmg_count"], 0)
        for changed in (dict(delay=0.45), dict(second=-7.4)):
            result = self.audit(**changed)
            self.assertEqual(result["warhawk_confirmed_player_hits"], 1)
            self.assertGreater(result["orphan_player_dmg_count"], 0)

    def test_exact_nine_tick_projectile_flight_is_inside_visual_window(self):
        from verify_wire_contract import outside_channel_window

        fired = struct.unpack(">f", struct.pack(">f", 31.55))[0]
        self.assertGreater(32.0 - fired, 0.45)
        self.assertFalse(outside_channel_window(fired, 32.0))
        self.assertTrue(outside_channel_window(fired, 32.05))
        self.assertTrue(outside_channel_window(31.5499, 32.0))


class RiseActorTests(unittest.TestCase):
    @staticmethod
    def spawn(template, skin, actor, slot, at=250.0):
        body = bytearray(117)
        struct.pack_into(">III", body, 0, template, skin, actor)
        body[116] = slot
        return frame(at, 0x03F2, body)

    def scene(
        self, *, left_skin=0xC10B41DA, right=True, tail=b"", solo=True, local=False
    ):
        mode = b"*GameMode_5v5_SoloBots*" if solo else b"*GameMode_Blitz*"
        data = (
            frame(250.0, 0x046F, mode.ljust(69, b"\0"))
            + frame(250.0, 0x03F3, hero(397, 1506, 1, 17))
            + self.spawn(329, 0xB53588B5, 6531, 37)
            + self.spawn(329, 0xB53588B5, 6530, 36)
            + self.spawn(330, left_skin, 6532, 54)
            + (self.spawn(330, 0xC10B41DA, 6533, 57) if right else b"")
            + tail
        )
        with TemporaryDirectory() as temp:
            path = Path(temp) / "scene.vgr"
            path.write_bytes(data)
            if local:
                with patch(
                    "verify_wire_contract.resolve_vgr_files",
                    return_value=("manifest:5v5_bots_solo", [path]),
                ):
                    return verify_replay(path)["checks"].get("rise_scene_actors")
            return verify_replay(path)["checks"].get("rise_scene_actors")

    def test_local_recording_must_declare_each_neutral_at_first_spawn(self):
        wing = self.spawn(331, 0x4DD5B7D0, 10621, 88, at=540.0)
        claw = self.spawn(332, 0x4DD5B7D0, 12621, 89, at=900.0)
        later = self.spawn(332, 0x4DD5B7D0, 12621, 89, at=900.05)
        after = frame(901.0, 0x042E, struct.pack(">IffH", 1506, 34.47, 18.42, 0))
        self.assertTrue(self.scene(tail=wing + claw + after, local=True)["pass"])
        self.assertIn(
            "missing dragon 331", self.scene(tail=claw + after, local=True)["value"]
        )
        self.assertIn(
            "missing dragon 332", self.scene(tail=wing + later, local=True)["value"]
        )
        # A partial ending at the spawn tick or non-simulation timestamps
        # cannot prove that a scheduled declaration was skipped.
        self.assertTrue(self.scene(tail=wing, local=True)["pass"])
        self.assertTrue(self.scene(tail=after)["pass"])

    def test_both_keepers_must_be_restored_with_their_own_skin(self):
        self.assertTrue(self.scene()["pass"])
        self.assertIn("6532 template 330", self.scene(left_skin=0xB53588B5)["value"])
        self.assertIn("6533 missing shop", self.scene(right=False)["value"])
        self.assertIsNone(self.scene(left_skin=0xB53588B5, solo=False))

    def test_detect_id_reuse_and_moves_without_a_second_spawn(self):
        for packet, reason in (
            (self.spawn(333, 0xEB39CE55, 12487, 74), "12487 dragon 333"),
            (self.spawn(335, 0xEB39CE55, 6530, 63), "6530 template 335"),
            (frame(347.05, 0x03F8, struct.pack(">Bff", 57, 75, -5)), "6533 0x03f8"),
            (
                frame(306.6, 0x042E, struct.pack(">IffH", 6586, 34.47, 18.42, 0)),
                "6586 0x042E",
            ),
        ):
            with self.subTest(reason=reason):
                result = self.scene(tail=packet)
                self.assertFalse(result["pass"])
                self.assertIn(reason, result["value"])


def checkpoint_metrics(first, second, source="manifest:5v5_bots_solo"):
    with TemporaryDirectory() as temp:
        paths = [Path(temp) / name for name in ("first.vgr", "second.vgr")]
        paths[0].write_bytes(first)
        paths[1].write_bytes(second)
        with patch(
            "verify_wire_contract.resolve_vgr_files", return_value=(source, paths)
        ):
            return verify_replay(Path(temp))["metrics"]["movement"]


def inara_spawn(x, z, flat=0.0):
    body = bytearray(hero(440, 1502, 1, 15)[:746])
    struct.pack_into(">fff", body, 18, x, 0, z)
    struct.pack_into(">ff", body, 74, 4.0, flat)
    return body


class RiseRecallWalkTests(unittest.TestCase):
    def correction(
        self, *, early=False, team=2, viewer=1, source="manifest:5v5_bots_solo",
        omit=None, timeout_instance=0x31000C, checkpoint_pos=None, teleport=(101., -3.),
        first_order=None, destination=(56.40535, 21.96822), correction=None, interrupt=False,
        explicit_boost=None,
    ):
        # suite43/medium: the two enemy Tony returns straddle checkpoints.
        if early:
            t, recall, pos, flat = 190., 187.20, (91.914612, 2.086841), 0.
            observed = (55.790379, 22.085052)
        else:
            t, recall, pos, flat = 1200., 1199.45, (101., -3.), 1.
            observed = (55.740383, 22.084240)
        actor = 1505
        first = frame(t - 10, 0x03F3, hero(925, 1500, viewer, 14))
        first += frame(t - 10, 0x03F3, hero(397, actor, team, 21))
        events = [
            (recall - 3.95, 0x043E, struct.pack(">IIeIH6x", actor, actor, 4., 0x31000C, 25)),
            (recall, 0x0446, struct.pack(">II6x", actor, timeout_instance)),
            (recall, 0x0409, struct.pack(">Ifff6x", actor, teleport[0], .06, teleport[1])),
            (recall, 0x041E, struct.pack(">IIfHB7x", actor, actor, 309., 5, 0)),
            (recall, 0x0445, struct.pack(">II6x", actor, 0x31000C)),
        ]
        for when, op, body in events:
            if op != omit:
                first += frame(when, op, body)
        spawn = bytearray(hero(397, actor, team, 21))
        x, z = checkpoint_pos or pos
        struct.pack_into(">fff", spawn, 18, x, .06, z)
        struct.pack_into(">ff", spawn, 74, 3.9, flat)
        second = frame(t, 0x03F3, spawn)
        if explicit_boost is not None:
            second += frame(t, 0x043E, struct.pack(">IIeIH6x", actor, actor, 5., 100, explicit_boost))
        if omit != 0x03F8:
            start = first_order if first_order is not None else (t if early else t + .25)
            second += frame(start, 0x03F8, struct.pack(">Bff", 21, *destination))
        if interrupt:
            second += frame(t + .5, 0x041E, struct.pack(">IIfHB7x", actor, 1500, -65., 5, 0))
        # The next order at the correction tick cannot establish the earlier walk.
        second += frame(t + 8.85, 0x03F8, struct.pack(">Bff", 21, 48.60535, 21.96822))
        second += frame(t + 8.85, 0x042E, struct.pack(">Iff2x", actor, *(correction or observed)))
        return checkpoint_metrics(first, second, source)["corr_042e_gt5u_jumps"]

    def test_hidden_recall_counts_one_decaying_window_for_both_departures(self):
        self.assertEqual(self.correction(early=True), 0)
        self.assertEqual(self.correction(), 0)
        # 43.61u walk budget + 5.17625u decay + existing 5u tolerance.
        self.assertEqual(self.correction(correction=(47.20, -3.)), 1)

    def test_explicit_speed_and_homeguard_evidence_do_not_stack(self):
        for definition, x in [(253, 14.), (279, 23.)]:
            with self.subTest(definition=definition):
                self.assertEqual(self.correction(explicit_boost=definition, correction=(x, -3.)), 1)

    def test_recall_evidence_is_local_alive_team_specific_and_interruptible(self):
        for op in (0x043E, 0x0446, 0x0409, 0x041E, 0x0445, 0x03F8):
            with self.subTest(omit=op):
                self.assertEqual(self.correction(omit=op), 1)
        for case in [
            dict(timeout_instance=0x31000D),
            dict(team=1, viewer=2),
            dict(viewer=2),
            dict(teleport=(-101., -3.)),
            dict(checkpoint_pos=(101., -15.)),
            dict(destination=(99., 1.)),
            dict(first_order=1205.),
            dict(interrupt=True),
            dict(source="raw-vgr"),
            dict(source="manifest:blitz_bots_solo"),
        ]:
            with self.subTest(case=case):
                self.assertEqual(self.correction(**case), 1)

    def walk_home(
        self, *, omit=None, departure=1738.95, offset=0., flat=1., interrupt=False,
        replay_goal=(56.40535, 21.96822357), correction=(55.740383, 22.084240),
        source="manifest:5v5_bots_solo",
    ):
        # suite45/very_easy: this return has no Withdraw or teleport. The
        # checkpoint is 21 boosted steps (7.2975u) beyond the fountain stop.
        spawn = bytearray(hero(397, 1505, 2, 21))
        struct.pack_into(">fff", spawn, 18, 62.391014, .06, 18.616905)
        struct.pack_into(">ff", spawn, 74, 3.9, 1.)
        first = frame(1730., 0x03F3, hero(925, 1500, 1, 14))
        first += frame(1730., 0x03F3, spawn)
        for label, t, op, body in [
            ("arrival", 1730., 0x03F8, "1542ca0000c0400000"),
            ("stop", 1738.20, 0x03FB, "000005e142ca00003d75be29c0400000000000000000"),
            ("heal", 1738.50, 0x041E, "000005e1000005e14321ad0800050000000000000000"),
            ("departure", departure, 0x03F8, "1542619f1441afbeec0000000000"),
        ]:
            if label != omit:
                first += frame(t, op, bytes.fromhex(body))
        if interrupt:
            first += frame(1739.5, 0x041E, struct.pack(">IIfHB7x", 1505, 1500, -65., 5, 0))
        struct.pack_into(">fff", spawn, 18, 94.632645 + offset, .06, .56506234)
        struct.pack_into(">ff", spawn, 74, 3.9, flat)
        second = frame(1740., 0x03F3, spawn)
        if omit != "reissue":
            second += frame(1740., 0x03F8, struct.pack(">Bff", 21, *replay_goal))
        second += frame(1747.55, 0x03F8, struct.pack(">Bff5x", 21, 48.60535, 21.96822))
        second += frame(1747.55, 0x042E, struct.pack(">Iff2x", 1505, *correction))
        return checkpoint_metrics(first, second, source)["corr_042e_gt5u_jumps"]

    def test_walked_home_requires_measured_spawn_speed_and_the_same_order(self):
        self.assertEqual(self.walk_home(), 0)
        for missing in ("arrival", "stop", "heal", "departure", "reissue"):
            with self.subTest(missing=missing):
                self.assertEqual(self.walk_home(omit=missing), 1)
        for case in [
            dict(departure=1739.),
            dict(departure=1738.951),
            dict(offset=.01),
            dict(flat=.5),
            dict(replay_goal=(56.5, 21.96822)),
            dict(interrupt=True),
            dict(source="raw-vgr"),
            dict(correction=(52., 22.084240)),  # Exceeds even the single decay window.
        ]:
            with self.subTest(case=case):
                self.assertEqual(self.walk_home(**case), 1)

    def reissued_departure(
        self, *, recall, omit=None, delay=0., offset=0., target=None,
        extra=False, gain=.3, purchase=786.45, base=3.9, interrupt=False,
        source="manifest:5v5_bots_solo",
    ):
        # Both local enemy Tony returns leave the fountain before the seek.
        # Keep the recorded positions independent of the distance calculation.
        if recall:
            pt, launch, end = 790., 788.55, 798.45
            position = "42ba2f703d75c28f3fb6b261"  # 29 ticks after buying boots
            correction = "000005e1425f19fd41b0adb00000"
            events = [
                (782.15, 0x043E, "000005e1000005e144000031000c0019000000000000"),
                (786.10, 0x0446, "000005e10031000c000000000000"),
                (786.10, 0x0409, "000005e142ca00003d75c28fc0400000000000000000"),
                (786.10, 0x041E, "000005e1000005e14413600000050000000000000000"),
                (786.10, 0x0445, "000005e10031000c000000000000"),
                (purchase, 0x041C, struct.pack(">IIfBBB7x", 1505, 0xFFFFFFFF, gain, 18, 1, 0).hex()),
            ]
        else:
            pt, launch, end = 610., 608.25, 618.85
            position = "42b7d4483d75c28f40058ecc"  # 35 ticks after respawning
            correction = "000005e1425f295941b0ae300000"
            events = [
                (607.85, 0x0409, "000005e142ca000000000000c0400000010000000000"),
                (608.15, 0x0432, "000005e142ca000000000000c0400000000000000000"),
            ]
        spawn = bytearray(hero(397, 1505, 2, 21))
        struct.pack_into(">f", spawn, 74, base)
        first = frame(pt - 10, 0x03F3, hero(925, 1500, 1, 14))
        first += frame(pt - 10, 0x03F3, spawn)
        goal = "1542619f1441afbeec"
        events.append((launch + delay, 0x03F8, goal + "0000000000"))
        if extra:
            events.append((launch + .1, 0x03F8, goal))
        if interrupt:
            events.append((launch + .2, 0x041E, struct.pack(">IIfHB7x", 1505, 1500, -65., 5, 0).hex()))
        for when, op, data in sorted(events, key=lambda entry: entry[0]):
            if op != omit:
                first += frame(when, op, bytes.fromhex(data))
        spawn[18:30] = bytes.fromhex(position)
        x = struct.unpack_from(">f", spawn, 18)[0]
        struct.pack_into(">f", spawn, 18, x + offset)
        struct.pack_into(">ff", spawn, 74, 3.9, .3 if recall else 0.)
        second = frame(pt, 0x03F3, spawn)
        second += frame(pt, 0x03F8, bytes.fromhex(target or goal))
        second += frame(end, 0x03F8, bytes.fromhex("1542426be141afbeec0000000000"))
        second += frame(end, 0x042E, bytes.fromhex(correction))
        return checkpoint_metrics(first, second, source)["corr_042e_gt5u_jumps"]

    def test_respawn_and_recall_reissue_require_the_exact_boosted_segment(self):
        for recall in (False, True):
            self.assertEqual(self.reissued_departure(recall=recall), 0)
            for case in [
                dict(omit=0x03F8), dict(delay=.05), dict(delay=.001), dict(offset=.01),
                dict(target="1542619f1541afbeec"), dict(base=3.8), dict(extra=True),
                dict(interrupt=True), dict(source="raw-vgr"),
            ]:
                with self.subTest(recall=recall, case=case):
                    self.assertEqual(self.reissued_departure(recall=recall, **case), 1)
        # The pending 0409 on death alone is not evidence of a return.
        self.assertEqual(self.reissued_departure(recall=False, omit=0x0432), 1)
        for case in [
            dict(omit=0x0409), dict(omit=0x0446), dict(omit=0x041E), dict(omit=0x0445),
            dict(omit=0x041C), dict(gain=.4), dict(purchase=788.55), dict(purchase=788.6),
        ]:
            with self.subTest(case=case):
                self.assertEqual(self.reissued_departure(recall=True, **case), 1)

    def redirected(self, *orders, launch=True, correction=None):
        # Very Easy, Tony: 13 boosted steps before the seek. The next
        # command changes lane waypoint 5.75 seconds after the reissue.
        spawn = bytearray(hero(397, 1505, 2, 21))
        struct.pack_into(">f", spawn, 74, 3.9)
        first = frame(240., 0x03F3, hero(925, 1500, 1, 14))
        first += frame(240., 0x03F3, spawn)
        for t, op, data in [
            (243.75, 0x043E, "000005e1000005e144000031000c0019000000000000"),
            (247.70, 0x0446, "000005e10031000c000000000000"),
            (247.70, 0x0409, "000005e142ca00003d75c28fc0400000000000000000"),
            (247.70, 0x041E, "000005e1000005e143aec00000050000000000000000"),
            (247.70, 0x0445, "000005e10031000c000000000000"),
        ]:
            first += frame(t, op, bytes.fromhex(data))
        goal = bytes.fromhex("15427c805c41cdfc5c")
        if launch:
            first += frame(249.35, 0x03F8, goal + bytes(5))
        spawn[18:30] = bytes.fromhex("42c3d6bc3d75c28fbf2966b0")
        second = frame(250., 0x03F3, spawn) + frame(250., 0x03F8, goal)
        second += b"".join(orders)
        second += frame(258.4, 0x03F8, bytes.fromhex("1542619f1441afbeec0000000000"))
        second += frame(258.4, 0x042E, correction or bytes.fromhex("000005e14279de3a419a4bfc0000"))
        return checkpoint_metrics(first, second)["corr_042e_gt5u_jumps"]

    def test_outward_redirects_do_not_extend_or_restart_the_credit(self):
        goal = bytes.fromhex("15427c805c4198b4ae0000000000")
        redirect = frame(255.75, 0x03F8, goal)
        later = frame(256., 0x03F8, struct.pack(">Bff5x", 21, 56.40535, 21.96822))
        self.assertEqual(self.redirected(redirect), 0)
        self.assertEqual(self.redirected(frame(255., 0x03F8, goal), later), 0)
        self.assertEqual(self.redirected(redirect, launch=False), 1)
        # The distance here needs more than one 5.17625u credit plus 5u tolerance.
        farther = struct.pack(">Iff2x", 1505, 57.467, 19.2871)
        self.assertEqual(self.redirected(redirect, later, correction=farther), 1)
        for order in [
            frame(254.95, 0x03F8, goal),
            frame(255.001, 0x03F8, goal),
            frame(255.75, 0x03F9, struct.pack(">BfffB", 21, 63.12535, 0., 19.08822, 1)),
            frame(255.75, 0x03F8, struct.pack(">Bff5x", 21, 101., -3.)),
            frame(255.75, 0x03F8, struct.pack(">Bff5x", 21, 80., 11.)),
            redirect + redirect,
        ]:
            with self.subTest(order=order):
                self.assertEqual(self.redirected(order), 1)


class VanguardWalkTests(unittest.TestCase):
    def walk(self, *, source=257, team=1, cancel=False, distance=5.181):
        # Solo Rise. Tony is slowed to 2.94 u/s. Ardan's local speed
        # buff adds 2 u/s only after he arrives at 1644.45.
        tony = bytearray(hero(397, 1506, 1, 17))
        struct.pack_into(">fff", tony, 18, -2.018, 0, 29.77)
        struct.pack_into(">f", tony, 74, 2.94)
        start = frame(1640, 0x03F3, tony)
        start += frame(1640, 0x03F3, hero(source, 1504, team, 16))
        start += frame(1644.15, 0x042E, struct.pack(">Iff2x", 1506, -2.018, 29.77))
        buff = struct.pack(">IIeIH6x", 1506, 1504, 2.0, 4196206, 519)
        start += frame(1644.45, 0x043E, buff)
        if cancel:
            start += frame(1644.6, 0x0445, struct.pack(">II6x", 1506, 4196206))
        stop = struct.pack(">IfffB5x", 1506, -2.018 + distance, 0, 29.77, 0)
        start += frame(1645.35, 0x03FB, stop)
        return checkpoint_metrics(start, frame(1650, 0x0470, b"\0"))

    def test_only_the_active_part_of_allied_vanguard_extends_the_walk(self):
        valid = self.walk()
        self.assertEqual(valid["walk_segments_evaluated"], 1)
        self.assertEqual(valid["walk_segments_over_10pct_fast"], 0)
        for case in [
            dict(source=397),
            dict(team=2),
            dict(cancel=True),
            dict(distance=6.1),
        ]:
            self.assertEqual(self.walk(**case)["walk_segments_over_10pct_fast"], 1)


class ForcedMoveCheckpointTests(unittest.TestCase):
    def movement(
        self,
        *,
        correction=1050.15,
        offset=0.0,
        checkpoint_offset=0.0,
        stop=False,
        source="manifest:5v5_bots_solo",
    ):
        # Inara 1502 crosses the 1050s checkpoint on an eight-unit 0403 dash.
        x, z = -57.08269119262695, -21.65460205078125
        first = frame(
            1049.70, 0x03F3, inara_spawn(-64.29747772216797, -18.19817543029785)
        )
        first += frame(
            1049.90,
            0x0403,
            struct.pack(">IffffBx", 1502, 32.00000762939453, x, 0, z, 0),
        )
        px, pz = -62.85451889038086 + checkpoint_offset, -18.889461517333984
        second = frame(1050.0, 0x03F3, inara_spawn(px, pz))
        if stop:
            second += frame(
                1050.05, 0x03FB, struct.pack(">IfffB5x", 1502, px, 0, pz, 0)
            )
        second += frame(correction, 0x042E, struct.pack(">Iff2x", 1502, x + offset, z))
        return checkpoint_metrics(first, second, source)

    def test_dash_after_a_partial_walk_speed_ramp_uses_the_observed_ray_and_ticks(self):
        # Inara C is projected at its first interval mean, +2.2578125.
        # The launch position after 10 walking steps differs by 0.046875u.
        start = frame(519.0, 0x03F3, inara_spawn(-39.961277, -46.46785))
        start += frame(
            519.15,
            0x041C,
            bytes.fromhex("000005deffffffff4010800012010000000000000000"),
        )
        stop = frame(
            519.20,
            0x03FB,
            bytes.fromhex("000005dec21fd8593d75be29c239df14000000000000"),
        )
        moves = frame(519.40, 0x03F9, bytes.fromhex("0fc1e809693d75be29c24fb87701"))
        moves += frame(
            519.90,
            0x0403,
            bytes.fromhex("000005de41ffffffc1efad0d3d75be29c24dd0fc0000"),
        )
        landing = bytes.fromhex("000005dec1efad0dc24dd0fc0000")
        px, pz = -35.68718338012695, -48.598636627197266
        for t, x, z, expected in [
            (520.15, px, pz, 0),
            (520.10, px, pz, 1),
            (520.20, px, pz, 1),
            (520.15, px + 0.01, pz, 1),
            # Same distance to the goal, wrong direction.
            (520.15, px, 2 * -51.45408630371094 - pz, 1),
        ]:
            with self.subTest(t=t, x=x, z=z):
                second = frame(520.0, 0x03F3, inara_spawn(x, z, 2.2578125))
                second += frame(t, 0x042E, landing)
                metrics = checkpoint_metrics(start + stop + moves, second)
                self.assertEqual(metrics["corr_042e_gt5u_jumps"], expected)
                if not expected:
                    self.assertEqual(metrics["sample_hero_042e_err1"], [])
        # Same ray, endpoint and timing, but the launch is farther away
        # than the maximum prefix error of a projected walk speed ramp.
        sx, sz = -39.96127700805664, -46.46784973144531
        far_stop = frame(
            519.20,
            0x03FB,
            struct.pack(
                ">IfffB5x", 1502, sx + (sx - px) / 20, 0, sz + (sz - pz) / 20, 0
            ),
        )
        second = frame(520.0, 0x03F3, inara_spawn(px, pz, 2.2578125))
        second += frame(520.15, 0x042E, landing)
        bad_launch = checkpoint_metrics(start + far_stop + moves, second)
        self.assertEqual(bad_launch["corr_042e_gt5u_jumps"], 1)

    def test_checkpoint_keeps_the_explicit_dash_velocity_and_destination(self):
        movement = self.movement()
        self.assertEqual(movement["corr_042e_gt5u_jumps"], 0)
        self.assertEqual(movement["sample_hero_042e_err1"], [])

    def test_bad_or_interrupted_dashes_still_report_the_snap(self):
        for case in [
            {"offset": 0.25},
            {"checkpoint_offset": -0.25},
            {"correction": 1050.10},
            {"correction": 1050.149},
            {"correction": 1050.20},
            {"stop": True},
            {"source": "single-file"},
        ]:
            with self.subTest(**case):
                self.assertEqual(self.movement(**case)["corr_042e_gt5u_jumps"], 1)


class WalkCheckpointTests(unittest.TestCase):
    def test_correction_budget_uses_the_same_pre_step_sample_as_walk_segments(self):
        # A local 210.0 checkpoint precedes that tick. Tony's next 042E at
        # 218.5 is 39.15 units away, inside the 34.2 + 5 budget for 171 ticks.
        spawn = bytearray(hero(397, 1505, 2, 21)[:746])
        spawn[18:30] = bytes.fromhex("42b418bc3d75c28f40486e85")
        spawn[74:86] = bytes.fromhex("4079999a0000000000000000")
        first = frame(200.0, 0x03F3, spawn)
        second = frame(210.0, 0x03F3, spawn)
        second += frame(210.0, 0x03F8, bytes.fromhex("1542619f1441afbeec"))
        second += frame(218.5, 0x03F8, bytes.fromhex("1542426be141afbeec0000000000"))
        correction = frame(
            218.5, 0x042E, bytes.fromhex("000005e1425f295941b0ae300000")
        )
        key = "corr_042e_gt5u_jumps"
        self.assertEqual(checkpoint_metrics(first, second + correction)[key], 0)
        raw = checkpoint_metrics(first, second + correction, "single-file")
        self.assertEqual(raw[key], 1)
        farther = frame(218.5, 0x042E, struct.pack(">Iff2x", 1505, 55.6, 22.09))
        self.assertEqual(checkpoint_metrics(first, second + farther)[key], 1)

    def test_first_step_after_local_snapshot_is_included_once(self):
        spawn = inara_spawn(-0.8762903213500977, -51.938350677490234, 1.0)
        first = frame(749.15, 0x03F3, spawn)
        second = frame(750.0, 0x03F3, spawn)
        second += frame(750.0, 0x03F8, bytes.fromhex("0f4115426ac25ff540"))
        second += frame(750.0, 0x03F9, bytes.fromhex("0f4115426a3d75be29c25ff54001"))
        correction = frame(
            750.45, 0x042E, bytes.fromhex("000005de3fb941a9c25371710000")
        )
        metrics = checkpoint_metrics(first, second + correction)
        self.assertEqual(metrics["walk_segments_evaluated"], 1)
        self.assertEqual(metrics["walk_max_normal_obs_speed"], 5.0)
        raw = checkpoint_metrics(first, second + correction, "single-file")
        self.assertEqual(raw["walk_max_excess_pct"], 11.1)
        too_far = frame(750.45, 0x042E, struct.pack(">Iff2x", 1502, 1.80, -52.86))
        fast = checkpoint_metrics(first, second + too_far)
        self.assertEqual(fast["walk_segments_over_10pct_fast"], 1)

    def test_arrival_at_checkpoint_counts_steps_from_first_move_after_stop(self):
        # Baron walked nine steps from 839.55 through 839.95 at 4.6u/s.
        spawn = bytearray(hero(261, 1509, 2, 23)[:746])
        struct.pack_into(">3f", spawn, 18, -9.52983856, 0, -57.3406944)
        struct.pack_into(">2f", spawn, 74, 3.6, 1.0)
        first = frame(830.0, 0x03F3, spawn)
        first += frame(
            838.60,
            0x03FB,
            bytes.fromhex("000005e5c1187a383d75be29c2655cdf000000000000"),
        )
        for move in [
            frame(839.55, 0x03F9, bytes.fromhex("17c19a09853d75be29c270350501")),
            frame(839.55, 0x03F8, struct.pack(">Bff", 23, -19.254648, -60.051777)),
        ]:
            with self.subTest(move=move):
                struct.pack_into(">3f", spawn, 18, -11.5238056, 0, -57.8965683)
                metrics = checkpoint_metrics(first + move, frame(840.0, 0x03F3, spawn))
                self.assertEqual(metrics["walk_segments_evaluated"], 1)
                self.assertEqual(metrics["walk_max_normal_obs_speed"], 4.6)
                struct.pack_into(">f", spawn, 18, -11.90)
                fast = checkpoint_metrics(first + move, frame(840.0, 0x03F3, spawn))
                self.assertEqual(fast["walk_segments_over_10pct_fast"], 1)


class BlitzBoostTests(unittest.TestCase):
    def test_sprint_projection_is_scoped_to_local_blitz_and_ordinary_movement(self):
        spawn = bytearray(hero(260, 1504, 1, 21))
        struct.pack_into(">f", spawn, 74, 4.0)
        sprint = struct.pack(">IIeIH", 1504, 1504, 3.0, 777, 282)
        walk = (0x03F8, struct.pack(">Bff", 21, 30.0, 0.0))
        dash = (0x0403, struct.pack(">Iffff", 1504, 9.0, 30.0, 0.0, 0.0))
        cancel = (0x0445, struct.pack(">II", 1504, 777))
        shorten = (0x0441, struct.pack(">IIf", 1504, 777, 0.25))
        stats = (0x041C, struct.pack(">IIfBBB", 1504, 0, 1.0, 18, 1, 0))
        local = "manifest:blitz_bots_solo"
        for kind, action, modification, position, errors in [
            (local, walk, None, 7, 0),
            (local, walk, cancel, 4.75, 0),
            (local, walk, shorten, 5.5, 0),
            (local, dash, None, 9, 0),
            (local, dash, stats, 9, 0),
            ("single-file", dash, stats, 9, 0),
            ("single-file", walk, None, 7, 1),
            ("manifest:practice", walk, None, 7, 1),
        ]:
            with (
                self.subTest(kind=kind, position=position),
                TemporaryDirectory() as temp,
            ):
                records = [(10, 0x03F3, spawn), (11, 0x043E, sprint), (11, *action)]
                if modification:
                    records.append((11.25, *modification))
                records.append((12, 0x042E, struct.pack(">Iff", 1504, position, 0)))
                path = Path(temp) / "sample.vgr"
                path.write_bytes(
                    b"".join(
                        struct.pack(">fIH", t, len(body) + 2, opcode) + body
                        for t, opcode, body in records
                    )
                )
                with patch(
                    "verify_wire_contract.resolve_vgr_files",
                    return_value=(kind, [path]),
                ):
                    result = verify_replay(path)
                self.assertEqual(
                    len(result["metrics"]["movement"]["sample_hero_042e_err1"]), errors
                )

    def test_match_start_fades_without_resetting_at_the_next_chunk(self):
        boosts = BlitzBoosts()
        boosts.apply(101, 254, 15, 20)
        self.assertAlmostEqual(boosts.distance(15, 35), 24.5)
        boosts.apply(101, 254, 30, 20)
        self.assertAlmostEqual(boosts.distance(30, 40), 1.53125)
        self.assertEqual(boosts.distance(35, 40), 0)

    def test_speed_uses_the_maximum_and_stops_at_each_deadline(self):
        boosts = BlitzBoosts()
        boosts.apply(101, 254, 15, 20)
        boosts.apply(102, 280, 15, 2)
        self.assertAlmostEqual(boosts.distance(15, 17), 4.655)
        boosts.apply(103, 282, 15, 3)
        self.assertAlmostEqual(boosts.distance(15, 19), 9 + 2.45 * 16.5 / 20)
        boosts.apply(103, 282, 16, 0)
        self.assertAlmostEqual(boosts.distance(16, 17), 2.45 * 18.5 / 20)
        boosts.apply(104, 279, 18, 2)
        # The decaying boost crosses the constant 2.0 speed during this interval.
        crossover = 20 - 40 / 2.45
        self.assertAlmostEqual(
            boosts.distance(18, 20), 4 + 0.5 * (crossover - 3) * (2.45 * 17 / 20 - 2)
        )

    def test_recharge_and_unrelated_buffs_do_not_add_speed(self):
        boosts = BlitzBoosts()
        boosts.apply(1, 256, 15, 1.5)
        boosts.apply(2, 21, 15, 10)
        self.assertEqual(boosts.distance(15, 25), 0)


class TurretBarrierTests(unittest.TestCase):
    @staticmethod
    def shot(pid, slot=17):
        return 0x040D, struct.pack(">IIIH3B5x", pid, 0x1813FA9A, 0, 113, 32, 32, slot)

    @staticmethod
    def hit(damage, target=1506):
        return 0x041E, struct.pack(">IIfHB7x", target, 2102, -damage, 5, 3)

    @staticmethod
    def shield(value, target=1506):
        return 0x041D, struct.pack(">IfBB4x", target, value, 4, 1)

    def audit(self, rows, passes):
        tower = bytearray(120)
        struct.pack_into(">III", tower, 0, 339, 0, 2102)
        tower[116] = 32
        tony = bytearray(hero(397, 1506, 1, 17))
        struct.pack_into(">f", tony, 294, 9.0)
        struct.pack_into(">f", tony, 50, 300.0)
        start = int(min(rows) // 10) * 10
        data = frame(start, 0x03F2, tower)
        data += frame(start, 0x03F3, tony)
        data += frame(start, 0x03F3, hero(925, 1500, 1, 14))
        for t, (opcode, body) in sorted(rows.items()):
            data += frame(t, opcode, body)
        with TemporaryDirectory() as temp:
            path = Path(temp) / "tower.vgr"
            path.write_bytes(data)
            result = verify_replay(path)
        metrics = result["metrics"]["combat"]
        self.assertEqual(
            result["checks"]["turret_damage_ramps_on_heroes"]["pass"], passes
        )
        self.assertEqual(len(metrics["turret_unramped_bursts"]), 0 if passes else 1)
        return metrics

    def test_long_barrier_requires_a_live_checkpoint_and_the_next_balance(self):
        # Baron versus the Rise tower at 692.15 s. A 90-second barrier
        # was declared again at 690 s with 55.75 seconds left.
        tower = bytearray(120)
        struct.pack_into(">III", tower, 0, 340, 0, 2008)
        tower[116] = 8
        baron = hero(261, 1509, 2, 23)
        first = frame(680, 0x03F3, baron)

        def checkpoint(dead, embedded):
            actor = bytearray(baron[:746])
            struct.pack_into(">I", actor, 330, int(dead))
            if embedded:
                struct.pack_into(">ff", actor, 338, 242.095535, 242.095535)
            return (
                frame(690, 0x03F2, tower)
                + frame(690, 0x03F3, actor)
                + (b"" if embedded else frame(690, *self.shield(242.095535, 1509)))
            )

        instance = 0x400A14

        def barrier(duration):
            body = struct.pack(">IIeIHH16x", 1509, 1509, duration, instance, 347, 1)
            return frame(690, 0x043F, body)

        shots = b""
        for fired, hit, pid, amount in [
            (692.15, 692.45, 12335, 53.530151),
            (693.15, 693.45, 12340, 306.418762),
            (694.15, 694.65, 12353, 424.272125),
            (697.5, 697.9, 12365, 424.272125),
        ]:
            shots += frame(
                fired,
                0x040D,
                struct.pack(">IIIHBBB5x", pid, 0x1813FA9A, 0, 113, 8, 8, 23),
            )
            if pid == 12335:
                shots += frame(hit, *self.shield(amount, 1509))
            else:
                shots += frame(
                    hit, 0x041E, struct.pack(">IIfHB7x", 1509, 2008, -amount, 5, 3)
                )
        for label, rows, ok in [
            ("active", barrier(55.75), True),
            ("embedded", barrier(55.75), True),
            ("dead", barrier(55.75), False),
            (
                "delta",
                barrier(55.75)
                + frame(691, 0x041D, struct.pack(">IfBB4x", 1509, -0.5, 4, 0)),
                False,
            ),
            ("no grant", b"", False),
            ("expired", barrier(2.0), False),
            (
                "cancelled",
                barrier(55.75)
                + frame(691, 0x0445, struct.pack(">II6x", 1509, instance)),
                False,
            ),
            (
                "balance changed",
                barrier(55.75) + frame(691, *self.shield(242.0, 1509)),
                False,
            ),
        ]:
            with self.subTest(case=label), TemporaryDirectory() as temp:
                paths = [Path(temp) / name for name in ("first.vgr", "second.vgr")]
                paths[0].write_bytes(first)
                updates = shots
                if label == "embedded":
                    updates = shots.replace(
                        frame(692.45, *self.shield(53.530151, 1509)),
                        frame(692.45, 0x041D, struct.pack(">IfBBBB2x", 1509, -188.565384, 4, 0, 1, 0)),
                    )
                    self.assertNotEqual(updates, shots)
                paths[1].write_bytes(checkpoint(label == "dead", label == "embedded") + rows + updates)
                with patch(
                    "verify_wire_contract.resolve_vgr_files",
                    return_value=("manifest:5v5_bots_solo", paths),
                ):
                    result = verify_replay(Path(temp))
                self.assertEqual(
                    result["checks"]["turret_damage_ramps_on_heroes"]["pass"], ok
                )
                if ok:
                    burst = result["metrics"]["combat"]["turret_fresh_bursts"][0]
                    self.assertEqual(burst["shielded_damage"], 188.565)

    def test_cap_survives_a_shielded_launch_at_exactly_five_seconds(self):
        # 213402, chunks 71-72. The visible HP impacts are 6.30s apart.
        rows = {
            713.0: self.shot(9745),
            713.5: self.hit(100),
            714.0: self.shot(9753),
            714.5: self.hit(162.5),
            716.45: self.shot(9772),
            717.15: self.hit(225),
            721.45: self.shot(9822),
            721.75: self.shield(335.8333),
            722.15: self.shield(110.8333),
            722.95: self.shot(9836),
            723.45: self.hit(225),
            726.75: self.shot(9859),
            727.25: self.hit(231.25),
            727.75: self.shot(9865),
            728.45: self.hit(231.25),
        }
        metrics = self.audit(rows, True)
        self.assertEqual(metrics["turret_shielded_bursts"][0]["shielded_damage"], 225.0)
        # Relative 041D grants and removals use the same balance as a
        # snapshot. Damage already carried by 041E must be consumed once.
        def delta(value):
            return 0x041D, struct.pack(">IfBBBB2x", 1506, value, 4, 0, 1, 0)

        relative = rows | {721.75: delta(335.8333), 722.15: delta(-225.)}
        self.audit(relative, True)
        self.audit(relative | {722.15: delta(-224.)}, False)
        earlier = {
            710.: delta(100.),
            711.: (0x041E, struct.pack(">IIfHB7x", 1506, 1500, -100., 5, 0)),
        }
        self.audit(earlier | rows | {721.75: delta(335.8333)}, True)
        stale = rows.copy()
        stale[721.5] = stale.pop(721.45)
        for case, altered in [
            ("over five seconds", stale),
            ("unproven cap", {t: v for t, v in rows.items() if t >= 716}),
            ("expired", rows | {722.15: self.shield(0)}),
            ("different damage", rows | {722.15: self.shield(111.8333)}),
            ("reused projectile", rows | {721.45: self.shot(9772)}),
            (
                "non-hero reset",
                rows | {720.0: (0x0415, struct.pack(">IIB", 2102, 6010, 0))},
            ),
        ]:
            with self.subTest(case=case):
                self.audit(altered, False)

    def test_shielded_opener_on_another_hero_must_predict_both_later_hits(self):
        # 213402, chunk 78. A minion also damages Tony's shield at 786.15.
        rows = {
            785.45: self.shot(10360),
            785.7: self.shield(387.946),
            785.95: self.shield(285.2433),
            786.15: self.shield(281.1892),
            787.95: self.shot(10393, 14),
            788.45: self.hit(166.8919, 1500),
            789.45: self.shot(10404, 14),
            789.95: self.hit(231.0811, 1500),
            791.45: self.shot(10413, 14),
            792.15: self.hit(231.0811, 1500),
        }
        metrics = self.audit(rows, True)
        burst = metrics["turret_fresh_bursts"][0]
        self.assertEqual((burst["shielded_target"], burst["ratio"]), (1506, 2.25))
        for case, altered in [
            ("wrong victim", rows | {785.45: self.shot(10360, 14)}),
            ("wrong follow-up", rows | {789.95: self.hit(230.0811, 1500)}),
            (
                "unconfirmed launch",
                rows | {785.45: (0x0415, struct.pack(">IIB", 2102, 1506, 0))},
            ),
            ("missing launch", {t: v for t, v in rows.items() if t != 787.95}),
            ("lost shield data", {t: v for t, v in rows.items() if t != 785.7}),
        ]:
            with self.subTest(case=case):
                self.audit(altered, False)

    def test_tony_first_residual_requires_a_live_grant_and_corresponding_drop(self):
        # 213402 561.55: level 9 and 300 bonus HP give 296 barrier.
        rows = {
            561.55: (
                0x043E,
                bytes.fromhex("000005e2000005e240000040074e035a000000000000"),
            ),
            562.45: self.shot(8511),
            562.65: self.shield(196.0),
            563.45: self.shot(8516),
            563.65: self.hit(162.5),
            564.45: self.shot(8522, 14),
            564.75: self.hit(212.5, 1500),
            566.95: self.shot(8532),
            567.45: self.hit(225),
            568.45: self.shot(8537),
            569.15: self.hit(225),
        }
        burst = self.audit(rows, True)["turret_fresh_bursts"][0]
        self.assertEqual((burst["first_dmg"], burst["ratio"]), (100.0, 2.25))
        # No 1.35x fallback for an earlier launch with no proven absorption.
        self.audit({t: v for t, v in rows.items() if t != 561.55}, False)
        self.audit(rows | {562.65: self.shield(195)}, False)
        level_up = (0x041C, struct.pack(">IIfBBB7x", 1506, 0, 10, 40, 0, 1))
        self.audit(rows | {561.0: level_up}, False)
        for opcode in (0x0441, 0x0445, 0x0446):
            with self.subTest(opcode=opcode):
                self.audit(
                    rows | {562.0: (opcode, struct.pack(">II", 1506, 0x40074E))}, False
                )

    def test_observed_shield_before_launch_requires_fresh_exact_loss(self):
        # 214413, chunk 51. The tower accounts for the first drop, not
        # the additional 79 damage just one tick later.
        rows = {
            517.05: self.shield(266.1212),
            517.3: self.shot(8515),
            518.0: self.shield(102.4848),
            518.05: self.shield(23.4848),
            518.3: self.shot(8521),
            518.6: self.hit(265.9091),
            519.3: self.shot(8534),
            519.5: self.hit(368.1818),
            520.3: self.shot(8544),
            520.6: self.hit(368.1818),
        }
        burst = self.audit(rows, True)["turret_fresh_bursts"][0]
        self.assertEqual((burst["shielded_damage"], burst["ratio"]), (163.636, 2.25))
        stale = rows.copy()
        stale[516.95] = stale.pop(517.05)
        self.audit(stale, False)
        self.audit(rows | {518.0: self.shield(101.4848)}, False)
        self.audit(rows | {517.3: self.shot(8515, 14)}, False)


class RangedBonusTests(unittest.TestCase):
    def test_hero_labels_match_the_native_templates(self):
        for template, name in [
            (244, "Adagio"),
            (255, "Skaarf"),
            (258, "Vox"),
            (259, "Fortress"),
            (260, "Rona"),
            (265, "Skye"),
            (276, "Samuel"),
            (285, "Celeste"),
            (397, "Tony"),
            (446, "San Feng"),
            (926, "Karas"),
        ]:
            with self.subTest(template=template):
                self.assertEqual(HERO_TEMPLATE_NAMES[template], name)
        self.assertNotIn(251, HERO_TEMPLATE_NAMES)

    def check_bonus(self, replay, expected_count):
        with TemporaryDirectory() as temp:
            path = Path(temp) / "sample.vgr"
            path.write_bytes(replay)
            result = verify_replay(path)
        check = result["checks"]["no_premature_0ms_ranged_bonus"]
        self.assertEqual(
            result["metrics"]["combat"]["premature_0ms_ranged_bonus_count"],
            expected_count,
        )
        self.assertEqual(check["pass"], expected_count == 0)

    def test_prior_projectile_flight_threshold(self):
        for flight_ms, expected in [(100, 1), (149.9, 1), (150, 0), (200, 0)]:
            with self.subTest(flight_ms=flight_ms):
                self.check_bonus(ranged_bonus_replay(flight_ms), expected)

    def test_same_frame_bonus_requires_evidence_of_prior_projectile(self):
        self.check_bonus(ranged_bonus_replay(), 1)
        self.check_bonus(ranged_bonus_replay(150, detonation_id=9999), 1)

    def test_forward_barrage_requires_a_matching_earlier_shot_and_impact(self):
        # Same-roster Solo Rise, 444.10s. The barrage crosses the launch
        # tick of a basic attack, which reaches the same hero 150ms later.
        def replay(*, detonation=0xB4D, slot=19, target=1506, ability=0, gap=0.1):
            def shot(t, pid):
                return frame(t, 0x040F, struct.pack(">I36xHBB2x", pid, 110, slot, slot))

            def hit(t, victim, amount, word):
                return frame(
                    t,
                    0x041E,
                    struct.pack(
                        ">IIfHB7x", victim, 1501, amount, word, int(word == 10)
                    ),
                )

            return (
                frame(440, 0x03F3, hero(265, 1501, 1, 19))
                + frame(440, 0x03F3, hero(397, 1506, 2, 17))
                + frame(442.7, 0x0416, struct.pack(">I3fB", 1501, -14, 0, 2, ability))
                + shot(443.9, 0xB4C)
                + shot(444.1 - gap, 0xB4D)
                + hit(444.0, target, -38.57, 10)
                + frame(444.0, 0x0410, struct.pack(">I3fB", 0xB4C, -7, 0.5, 1.36, 1))
                + frame(444.1, 0x0415, struct.pack(">IIB", 1501, 1506, 13))
                + frame(444.1, 0x040D, struct.pack(">I8xH3B5x", 30370, 108, 19, 19, 17))
                + shot(444.1, 0xB4E)
                + hit(444.1, 1506, -51.42, 10)
                + frame(
                    444.1, 0x0410, struct.pack(">I3fB", detonation, -7, 0.5, 1.36, 1)
                )
                + hit(444.25, 1506, -69.87, 5)
            )

        self.check_bonus(replay(), 0)
        self.check_bonus(replay(detonation=0xB4E), 1)
        self.check_bonus(replay(slot=17), 1)
        self.check_bonus(replay(target=1500), 1)
        self.check_bonus(replay(ability=1), 1)
        self.check_bonus(replay(gap=0.099), 1)


if __name__ == "__main__":
    unittest.main()
