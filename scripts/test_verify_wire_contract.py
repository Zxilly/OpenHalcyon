import hashlib
import json
import math
from pathlib import Path
import struct
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

# Keep sibling script imports available under python -m unittest scripts/...
if __package__:
    sys.path.insert(0, str(Path(__file__).resolve().parent))

import verify_wire_contract as wire
from verify_wire_contract import (
    BUFF_DEFS_CLEARED_BY_DEATH, SlowStats,
    ActionBoosts, HERO_MOVE_SPEED_OFFSET, HERO_RANKS_OFFSET, HERO_TEMPLATE_NAMES,
    OP_ACTOR_DEAD, OP_ACTOR_DEATH, OP_ACTOR_RESPAWN, OP_DESTROY_ENTITY,
    RiverBoosts, WalkSlows, absorb_damage, buff_lifecycle_check, live_vgr_records, verify_replay, vgr_records,
)



class RecordingClock(unittest.TestCase):
    def test_only_complete_host_streams_require_ordered_tick_labels(self):
        def raw(*times):
            return b"".join(struct.pack(">fIH", t, 2, 0xFFFF) for t in times)

        local = raw(1.25, 1.25, 7.5)
        self.assertEqual(live_vgr_records(local, "local", 1.25), list(vgr_records(local)))
        for partial in [b"", local[:-1], local + b"\0", local + struct.pack(">fI", 8, 1)]:
            with self.assertRaisesRegex(ValueError, "incomplete reference chunk"):
                live_vgr_records(partial, "local")
        for times in [(0.55,), (1.25, 1.20), (1.25, 1.26), (float("inf"),), (float("nan"),)]:
            with self.subTest(times=times), self.assertRaisesRegex(ValueError, "invalid frame time"):
                live_vgr_records(raw(*times), "local", 1.0)
            self.assertEqual(len(list(vgr_records(raw(*times) + b"\0"))), len(times))


def hero(template, actor, team, slot):
    body = bytearray(750)
    struct.pack_into(">IIII", body, 0, template, 0, actor, team)
    body[745] = slot
    return bytes(body)


class AmmunitionTests(unittest.TestCase):
    def check_mutations(self, rows, check, changes):
        self.assertTrue(check(rows))
        for index, offsets in changes:
            for offset in offsets:
                with self.subTest(index=index, offset=offset):
                    changed = rows.copy()
                    ci, t, op, body = rows[index]
                    bad = bytearray(body)
                    bad[offset] ^= 1
                    changed[index] = ci, t, op, bytes(bad)
                    self.assertFalse(check(changed))


    def test_mixed_ammunition_requires_three_independent_cycles(self):
        # Petal C +4992/+5064, Silvernail A +3000/+3216 and Viola A.
        heroes = {1501: {"template": 246}, 1504: {"template": 432}, 1505: {"template": 924}}
        rows = [
            (0, 1., 0x0416, struct.pack(">I3fB", 1505, 1., 0., 1., 0)),
            (0, 1., 0x0428, struct.pack(">IIfB", 1505, 385504777, .3, 1)),
            (0, 1., 0x0429, struct.pack(">IIIB", 1505, 0, 1, 1)),
            (0, 2., 0x0415, struct.pack(">IIB", 1501, 0xffffffff, 2)),
            (0, 2.15, 0x0428, struct.pack(">IIfB", 1501, 0xba69e7ac, .4, 1)),
            (0, 2.15, 0x0429, struct.pack(">IIIB", 1501, 2, 2, 1)),
            (0, 3., 0x0416, struct.pack(">I3fB", 1504, 1., 0., 1., 2)),
            (0, 3., 0x0428, struct.pack(">IIfB", 1504, 0x5f70e4bf, .5, 1)),
            (0, 3., 0x0429, struct.pack(">IIIB", 1504, 2, 1, 1)),
            (0, 4., 0x0429, struct.pack(">IIIB", 1505, 0, 2, 1)),
            (1, 10., 0x0429, struct.pack(">IIIB", 1504, 2, 2, 1)),
            (3, 32.15, 0x0429, struct.pack(">IIIB", 1501, 2, 3, 1)),
            (3, 33., 0x03F1, b""),
        ]

        rows = [(ci, wire.binary32(t), op, b) for ci, t, op, b in rows]

        def check(r):
            return wire.verified_mixed_charges(r, heroes)

        self.check_mutations(rows, check, [
            (0, [16]), (1, [7, 8]), (2, [7, 11, 12]), (3, [7, 8]), (4, [7, 8, 12]),
            (5, [3, 7, 11, 12]), (6, [16]), (7, [7, 8, 12]), (8, [7, 11, 12]),
            (9, [11]), (10, [7, 11]), (11, [7, 11]),
        ])
        self.assertFalse(check(rows[:-1]))
        for index in (9, 10, 11):
            changed = rows.copy()
            changed[index] = (0, 4.5 if index != 9 else 2., *rows[index][2:])
            self.assertFalse(check(changed))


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


class CheckpointMotionTests(unittest.TestCase):
    def test_fold_pad_return_needs_masked_identity_pulses_and_exact_stop(self):
        mode = b"*GameMode_HF_SoloBots*".ljust(64, b"\0")
        settings = struct.pack(">I28x64s4xB", 1500, mode, 1)
        opening = bytearray(hero(446, 1505, 2, 22))
        opening[18:30] = bytes.fromhex("42a670a43fdf9ffa3f3851ec")
        masked = bytearray(opening)
        masked[18:30] = bytes.fromhex("c06369603be7a8f8bfaf3f22")
        masked[713:737] = bytes.fromhex("010101010101010100000f00000000000000000000000000")
        rows = [(0, 0., 0x3f3, opening), (31, 310., 0x3e9, settings),
                (31, 310., 0x3f3, masked), (31, 310., 0x470, b"\0"),
                (31, 313.15, 0x3f8, bytes.fromhex("1642a670a43f3851ec"))]
        for t, handle in [(318., 0x2d81), (318.5, 0x2d84)]:
            for definition, seconds in [(251, 1.5), (253, 5.)]:
                rows.append((31, t, 0x43e, AralWireTests.grant(1505, 1505, definition, seconds, handle)))
                handle += 1
        rows += [(31, 318.95, 0x3fb, bytes.fromhex("000005e142a670a43fdf9ffa3f3851ec000000000000")),
                 (31, 318.95, 0x42e, bytes.fromhex("000005e142a670a43f3851ec"))]

        def check(events):
            return wire.fold_platform_return(events, len(events)-1, 1505)

        self.assertTrue(check(rows))
        self.assertTrue(check(rows[:4]+rows[5:]))
        self.assertFalse(check(rows[:5]+rows[7:]))
        for j, offset in [(0, 19), (1, 100), (2, 723), (4, 3), (5, 15), (6, 8),
                          (7, 7), (8, 15), (9, 11), (9, 21), (10, 5)]:
            with self.subTest(row=j, offset=offset):
                changed = bytearray(rows[j][3])
                changed[offset] ^= 1
                self.assertFalse(check(rows[:j]+[(*rows[j][:3], changed)]+rows[j+1:]))

    def test_fold_masked_dash_endpoint_requires_the_exact_launch_fix(self):
        # 8033dd36 #4266..69 repeats the origin immediately after 0403.
        # c65272bb chunk 1 #67 supplies the masked checkpoint layout.
        mode = b"*GameMode_HF_SoloBots*".ljust(64, b"\0")
        settings = struct.pack(">I28x64s4xB", 1500, mode, 1)
        original = hero(249, 1504, 2, 20)
        origin = bytes.fromhex("000005e04045ac7340242ae00000")
        slide = bytes.fromhex("000005e041a0072a40963be43d192e1f3fafcabf0000")
        restored = bytearray(original)
        restored[713:737] = bytes.fromhex("010101010101010100000f00000000000000000000000000")
        restored[18:30] = slide[8:20]
        for change in ("", "prior", "actor", "late", "mode", "padding", "speed", "flight", "later"):
            with self.subTest(change=change):
                dash = bytearray(slide)
                if change == "mode":
                    dash[20] = 1
                if change == "padding":
                    dash[21] = 1
                if change in ("speed", "flight"):
                    struct.pack_into(">f", dash, 4, 0. if change == "speed" else .1)
                other = bytes.fromhex("000005e04045ac7340242ae10000")
                rows = [(0, 0., 0x03e9, settings), (0, 0., 0x046f, mode + bytes(5)),
                        (0, 0., 0x03f3, original), (0, 0., 0x0470, bytes(1)),
                        (0, 2., 0x042e, other if change == "prior" else origin),
                        (0, 2., 0x0403, bytes(dash)),
                        (0, 2.1 if change == "late" else 2., 0x042e, origin)]
                if change == "actor":
                    rows[5] = 0, 2., 0x0403, struct.pack(">I", 1503) + slide[4:]
                if change == "later":
                    rows.append((0, 3., 0x042e, other))
                rows.extend([(1, 10., 0x03e9, settings), (1, 10., 0x046f, mode + bytes(5)),
                             (1, 10., 0x03f3, bytes(restored))])
                self.assertEqual(wire.fold_restored_positions(rows), set() if change else {len(rows)-1})

    def test_fold_seek_keeps_the_live_walk_budget_and_still_rejects_snaps(self):
        mode = b"*GameMode_HF_SoloBots*".ljust(64, b"\0")
        settings = struct.pack(">I28x64s4xB", 1500, mode, 1)
        enemy = bytearray(hero(249, 1503, 2, 20))
        struct.pack_into(">f", enemy, HERO_MOVE_SPEED_OFFSET, 4.)
        opening = [(0, 0., 0x03E9, settings), (0, 0., 0x046F, mode + bytes(5)),
                   (0, 0., 0x03F3, hero(242, 1500, 1, 16)), (0, 0., 0x03F3, bytes(enemy)),
                   (0, 0., 0x0470, bytes(1)), (0, 2., 0x042E, struct.pack(">Iff", 1503, 0., 0.))]
        for visible, distance, expected in [(False, 20., True), (False, 60., False), (True, 20., False)]:
            with self.subTest(visible=visible, distance=distance):
                enemy[713:721] = bytes([1]) * 8
                enemy[722], enemy[723] = int(visible), 15
                seek = [(1, 10., 0x03E9, settings), (1, 10., 0x046F, mode + bytes(5)),
                        (1, 10., 0x03F3, bytes(enemy)), (1, 10., 0x0470, bytes(1)),
                        (1, 10.5, 0x042E, struct.pack(">Iff", 1503, distance, 0.))]
                with patch.object(wire, "resolve_vgr_files", return_value=("manifest:standard_bots_solo", [])), \
                        patch.object(wire, "read_all_records", return_value=opening + seek):
                    result = verify_replay(Path("fold"))
                self.assertEqual(result["checks"]["corr_042e_no_gt5u_snaps"]["pass"], expected)

    def test_fold_fog_repeats_only_the_registered_live_position(self):
        # c65272bb chunk 1 #67, actor 1519. The team mask is independent
        # of the position. Fold uses the same 24 bytes for a masked slot.
        mode = b"*GameMode_HF_SoloBots*".ljust(64, b"\0")
        settings = struct.pack(">I28x64s4xB", 1500, mode, 1)
        for change in ("", "slot", "actor", "team", "template", "mask", "aux", "required",
                       "position", "later fix", "removed", "viewer", "scene", "live"):
            with self.subTest(change=change):
                original = hero(249, 1503, 2, 20)
                restored = bytearray(original)
                restored[713:737] = bytes.fromhex("010101010101010100000f00000000000000000000000000")
                struct.pack_into(">fff", restored, 18, -4., .007, 5.)
                for name, offset in (("slot", 745), ("actor", 11), ("team", 15), ("template", 3),
                                     ("mask", 722), ("aux", 730), ("required", 714), ("position", 29)):
                    if change == name:
                        restored[offset] ^= 1
                rows = [(0, 0., 0x03E9, settings), (0, 0., 0x046F, mode + bytes(5)),
                        (0, 0., 0x03F3, original), (0, 0., 0x0470, bytes(1)),
                        (0, 1., 0x042E, struct.pack(">Iff", 1503, -4., 5.))]
                if change == "later fix":
                    rows.append((0, 2., 0x042E, struct.pack(">Iff", 1503, -3., 5.)))
                if change == "removed":
                    rows.append((0, 2., 0x040B, struct.pack(">I", 1503)))
                rows.extend([(1, 10., 0x03E9, bytes(101) if change == "viewer" else settings),
                             (1, 10., 0x046F, bytes(69) if change == "scene" else mode + bytes(5))])
                if change == "live":
                    rows.append((1, 10., 0x0470, bytes(1)))
                rows.append((1, 10., 0x03F3, bytes(restored)))
                self.assertEqual(wire.fold_restored_positions(rows), set() if change else {len(rows)-1})

    def test_aral_walk_sample_needs_the_published_route_and_both_sight_rows(self):
        # b98d3255 +1009. At 180 s Lance resumes the 178.85 s order.
        # c65272bb chunk 2 #57 repeats the same slot and planar words
        # as chunk 1 #1353. A changed goal is a new order.
        for change in ("", "slot", "goal", "order", "time", "viewer", "ally", "hidden",
                       "dead", "mask", "chunk", "dismissed", "padding"):
            with self.subTest(change=change):
                body = bytearray(hero(275, 1501, 2, 17))
                body[714], body[723] = 1, 15
                body[333] = int(change == "dead")
                body[722] = int(change == "mask")
                order = bytes.fromhex("114207ec20bf9d0125")
                goal = struct.unpack_from(">ff", order, 1)
                if change == "slot":
                    order = bytes([18]) + order[1:]
                if change == "goal":
                    order = order[:-1] + bytes([order[-1] ^ 1])
                if change == "padding":
                    order += bytes(4) + b"\1"
                rows = [(1, 180., 0x03F3, bytes(body)), (1, 180., 0x03F8, order),
                        (1, 180., 0x042B, struct.pack(">I4B", 1501, 1 + (change == "viewer"), 1,
                                                      0 if change == "hidden" else 5, 0)),
                        (1 + (change == "chunk"), 180., 0x042B,
                         struct.pack(">I4B", 1501 + (change == "ally"), 2, 1, 15, 0))]
                if change == "dismissed":
                    rows.insert(1, (1, 180., 0x0470, bytes(1)))
                ev = wire.AralEvidence([AralWireTests.scene], {})
                ev.viewer_team, ev.checkpoint = 1, (1, 180.)
                moves = [(180. if change == "time" else 178.85, 0x03F9 if change == "order" else 0x03F8, *goal)]
                self.assertEqual(ev.restored_walk(rows, 0, moves), not change)


class AralWireTests(unittest.TestCase):
    scene = (0, 0., 0x046F, b"*GameMode_Aral_Casual*".ljust(69, b"\0"))

    @staticmethod
    def grant(target, source, definition, duration, instance=42):
        return struct.pack(">IIeIH", target, source, duration, instance, definition)

    @staticmethod
    def spawn(template, owner):
        return struct.pack(">I4xI100xIB", template, 4000, owner, 35)

    @staticmethod
    def hit(target, source, amount, word=10, kind=1):
        return struct.pack(">IIfHBB", target, source, amount, word, kind, 0)

    def audit(self, template, rows):
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "aral.vgr"
            path.write_bytes(frame(*self.scene[1:]) + frame(0, 0x03F3, hero(template, 1500, 1, 16))
                             + frame(0, 0x03F3, hero(245, 1501, 2, 17))
                             + b"".join(frame(*row) for row in rows))
            return verify_replay(path)

    def evidence(self, template, rows):
        from verify_wire_contract import AralEvidence
        records = [self.scene] + [(0, *row) for row in rows]
        evidence = AralEvidence(records, {1500: template, 1501: 245, 2001: 287})
        for i in range(len(records)):
            evidence.observe(records, i)
        return evidence, records


    def test_fog_distance_only_credits_confirmed_action_time_at_sight_gain(self):
        from verify_wire_contract import AralEvidence
        for change in ("", "item", "consumed", "source", "team", "duration", "visible", "sight", "rally"):
            rows = [self.scene, (0, 1., 0x43d, struct.pack(">III", 1500, 496 if change == "item" else 497, 77))]
            if change == "consumed":
                rows.append((0, 1., 0x44b, struct.pack(">II", 1500, 77)))
            if change != "visible":
                rows.append((0, 2., 0x42b, struct.pack(">I4B", 1500, 1, 1, 0, 0)))
            if change == "rally":
                rows.append((0, 3., 0x43e, self.grant(1500, 1500, 1164, 9.)))
            else:
                for handle in (40, 41):
                    sprint = self.grant(1501, 1501 if change == "source" else 1500, 282,
                                        2. if change == "duration" else 3., handle)
                    rows.append((0, 3., 0x43e, sprint))
            rows.extend([(0, 7., 0x42e, struct.pack(">Iff", 1500, 1., 1.)),
                         (0, 7., 0x42b, struct.pack(">I4B", 1500, 1, 1, int(change != "sight"), 0))])
            e = AralEvidence(rows, {1500: 440 if change == "rally" else 245, 1501: 249})
            e.viewer_team = 1
            e.sides.update({1500: 2, 1501: 1 if change == "team" else 2})
            for i in range(len(rows)-2):
                e.observe(rows, i)
            self.assertAlmostEqual(e.hidden_distance(rows, len(rows)-2, 4.),
                                   2.5 * 3 * 6.5/9 if change == "rally" else 0. if change else 6., msg=change)

    def test_capped_turret_refresh_needs_two_witnessed_layers(self):
        from verify_wire_contract import TurretRamp, aral_turret_amp
        for change in ("", "source", "stat", "school", "expired", "reused", "one_layer"):
            ramp = TurretRamp()
            for n, t in enumerate((1., 3., 8. if change == "expired" else 6.)):
                instance = 51 if change == "reused" and n == 2 else 50+n
                rows = [(0, t, 0x41e, self.hit(1500, 2007, -210., 0, 2 if change == "school" else 3)),
                        (0, t, 0x43e, self.grant(2007, 2006 if change == "source" else 2007, 193, 4., instance))]
                delta = .5 if change == "stat" or change == "one_layer" and n == 1 else .625
                for stat in (13, 14):
                    rows.append((0, t, 0x41c, struct.pack(">IIfBBH", 2007, 0xffffffff, delta if n < 2 else 0., stat, 1, 0)))
                if aral_turret_amp(rows, 1, {1500}, ramp if ramp.instance else None):
                    ramp.apply(t, instance, 4.)
            self.assertEqual(ramp.expiries == [10.], not change, change)

    def test_chase_brake_requires_face_swing_reveals_and_skye_lock(self):
        from verify_wire_contract import AralEvidence
        for skye in (False, True):
            for change in ("", "point", "victim", "selector", "reveal", "mode", "tick", "lock"):
                stop = (0, 2., 0x3fb, struct.pack(">IfffB", 1500, 0., 0., 0., 0))
                face = (0, 2., 0x3fa, struct.pack(">IIfff", 1500, 1501, float(change == "point"), 0., 0.))
                rows = [stop, face] if skye else [face, stop]
                play = struct.pack(">IIB", 1500, 1502 if change == "victim" else 1501,
                                   1 if change == "selector" else 13 if skye else 7)
                rows.extend([(0, 2.1 if change == "tick" else 2., 0x415, play),
                             (0, 2., 0x43e, self.grant(1500, 1500, 61, 2.2)),
                             (0, 2., 0x43e, self.grant(1500, 1500, 65 if change == "reveal" else 66, 2.2, 43))])
                if skye and change != "lock":
                    rows.append((0, 2., 0x43e, self.grant(1500, 1500, 605, 1.69921875, 44)))
                e = AralEvidence(rows, {1500: 265 if skye else 259, 1501: 245})
                self.assertEqual(e.attack_stop(rows, 0 if skye else 1, blitz=skye and change != "mode",
                                               rise=not skye and change != "mode"),
                                 not change or change == "lock" and not skye, (skye, change))


    def test_hidden_sprint_needs_the_owner_and_viewer_in_the_same_bundle(self):
        from verify_wire_contract import AralEvidence, MATCH_VIEWER, ARAL_MODE, OP_MATCH_SETTINGS
        ev = AralEvidence([self.scene], {})
        ev.viewer = 1502
        ev.sides.update({1501: 2, 1503: 2, 1502: 1})
        ev.equipment[1501][2005] = 497
        rows = [frame(0., OP_MATCH_SETTINGS, MATCH_VIEWER.pack(1501, ARAL_MODE, 2)),
                frame(2., 0x44c, bytes.fromhex("000005dd000007d5ffffffff00000000000000000200")),
                frame(2., 0x43e, self.grant(1501, 1501, 61, 2.2)),
                frame(2., 0x43e, self.grant(1503, 1501, 282, 3., 43)),
                frame(2., 0x43e, self.grant(1501, 1501, 282, 3., 44))]
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            seats = root / "outcome-seats"
            seats.mkdir()
            owner = seats / "1501.vgr"
            viewer = root / "live.vgr"
            viewer.write_bytes(frame(0., OP_MATCH_SETTINGS, MATCH_VIEWER.pack(1502, ARAL_MODE, 1)))
            for skip in [None, *range(len(rows))]:
                owner.write_bytes(b"".join(r for i, r in enumerate(rows) if i != skip))
                hashes = [""] * 6
                for index, path in [(1, owner), (2, viewer)]:
                    hashes[index] = hashlib.sha256(path.read_bytes()).hexdigest()
                (seats / "index.json").write_text(json.dumps(dict(viewer=1502, seat_sha256=hashes)))
                self.assertEqual(ev.seat_sprint(root, 1501, 1., 6.), 9. if skip is None else 0., skip)
                self.assertEqual(ev.seat_sprint(root, 1501, 1., 4.), 0.)
                owner.write_bytes(b"".join(rows) + rows[0])
                self.assertEqual(ev.seat_sprint(root, 1501, 1., 6.), 0.)

    def test_platform_tail_needs_consecutive_full_pulses_and_regen(self):
        # b98d3255 #762..63, #766..67, in native and padded VGR form.
        for change in ("", "padded", "missing", "duration", "cancel", "pair", "handle",
                       "flags", "cadence", "speed", "expired"):
            actor = bytearray(hero(913, 1504, 2, 20))
            struct.pack_into(">f", actor, HERO_MOVE_SPEED_OFFSET, 7.1)
            data = frame(*self.scene[1:]) + frame(0., 0x3f3, actor)
            for j, t in enumerate((39.4 if change == "cadence" else 39.5, 40.)):
                if not j and change == "missing":
                    continue
                handle = 42 if change == "handle" else 42 + j
                data += frame(t, 0x43e, self.grant(1504, 1504, 254, 19. if change == "duration" else 20., handle))
                regen = self.grant(1504, 1504, 173 if change == "pair" else 174, 1.5, 51+j)
                regen += struct.pack(">H10xH4x", 1, 453 if change == "flags" else 452)
                data += frame(t, 0x43f, regen.ljust(38, b"\0") if change == "padded" else regen)
            if change == "cancel":
                data += frame(41., 0x445, struct.pack(">II", 1504, 43))
            start = 61. if change == "expired" else 56.
            data += frame(start, 0x42e, struct.pack(">Iff", 1504, 0., 0.))
            data += frame(start+3., 0x42e, struct.pack(">Iff", 1504, 23. if change == "speed" else 22.7, 0.))
            result = replay_chunks(data, source="manifest:casual_aral")
            self.assertEqual(result["metrics"]["movement"]["walk_segments_evaluated"], 1, change)
            self.assertEqual(result["checks"]["abs_walk_speed_within_cap"]["pass"],
                             change in ("", "padded"), change)

    def test_first_pad_pulse_requires_a_matching_respawn_and_both_regen_grants(self):
        # 8454884c #11591..93 and #11675..77. One pulse without
        # the preceding respawn is already a negative case above.
        actor = bytearray(hero(913, 1505, 1, 21))
        struct.pack_into(">f", actor, HERO_MOVE_SPEED_OFFSET, 7.1)
        opening = frame(*self.scene[1:]) + frame(0., 0x3f3, actor)
        grants = [
            (39.5, 0x432, "000005e1c29a0f5c3fa66666bff851ec000000000000"),
            (39.5, 0x43f, "000005e1000005e14000000012dc00fb00070000000000000000000000000000000000000000"),
            (39.5, 0x43f, "000005e1000005e13e00000012dd00ae00010000000000000000000001c40000000000000000"),
            (40., 0x43e, "000005e1000005e13e00000012eb0079000000000000"),
            (40., 0x43e, "000005e1000005e14d00000012ed00fe000000000000"),
            (40., 0x43f, "000005e1000005e13e00000012ec00ae00010000000000000000000001c40000000000000000"),
        ]

        def check(rows, expected, *, end=22.7, extra=b""):
            data = opening + b"".join(frame(*row) for row in rows) + extra
            data += frame(56., 0x42e, struct.pack(">Iff", 1505, 0., 0.))
            data += frame(59., 0x42e, struct.pack(">Iff", 1505, end, 0.))
            result = replay_chunks(data, source="manifest:casual_aral")
            self.assertEqual(result["metrics"]["movement"]["walk_segments_evaluated"], 1)
            self.assertEqual(result["checks"]["abs_walk_speed_within_cap"]["pass"], expected)

        rows = [(t, op, bytes.fromhex(b)) for t, op, b in grants]
        check(rows, True)
        check(rows, False, end=23.)
        check(rows, False, extra=frame(41., 0x445, struct.pack(">II", 1505, 0x12ed)))
        check([(39.4 if t == 39.5 else t, op, b) for t, op, b in rows], False)
        for i, offsets in enumerate(([3, 7], [7, 8, 15, 17], [3, 8, 15, 29],
                                     [3, 8, 15], [7, 8, 13, 15], [7, 15, 29])):
            check(rows[:i]+rows[i+1:], False)
            t, op, body = rows[i]
            for offset in offsets:
                bad = bytearray(body)
                bad[offset] ^= 1
                check(rows[:i]+[(t, op, bad)]+rows[i+1:], False)

    def test_rally_walk_cap_requires_paired_pulses_across_the_whole_segment(self):
        # b98d3255 #17472..74 and #17508..10: 043e ally, then Inara.
        for change in ("", "hero", "team", "missing", "cadence", "duration", "handle",
                       "source", "first", "last", "speed", "stat", "cancel"):
            actor = bytearray(hero(243, 1505, 1, 18))
            struct.pack_into(">f", actor, HERO_MOVE_SPEED_OFFSET, 7.6 if change == "stat" else 5.6)
            source = hero(259 if change == "hero" else 440, 1503, 2 if change == "team" else 1, 17)
            rows = [frame(*self.scene[1:]), frame(0., 0x3f3, actor), frame(0., 0x3f3, source)]
            for j in range(5):
                t = 39.95 + j * .2
                if j == 2 and change == "cadence":
                    t += .05
                duration = 7. if j == 2 and change == "duration" else 8.
                if (j, change) not in ((0, "first"), (4, "last")):
                    rows.append(frame(t, 0x43e, self.grant(1505, 1503, 1164, duration, 42 + j*4)))
                    if j != 2 or change != "missing":
                        rows.append(frame(t, 0x43e, self.grant(
                            1503, 1505 if j == 2 and change == "source" else 1503, 1164, duration,
                            55 if j == 2 and change == "handle" else 43 + j*4)))
                if j == 0:
                    rows.append(frame(40., 0x42e, struct.pack(">Iff", 1505, 0., 0.)))
                if j == 2 and change == "cancel":
                    rows.append(frame(40.4, 0x445, struct.pack(">II", 1505, 50)))
            rows.append(frame(40.75, 0x42e, struct.pack(">Iff", 1505, 6.2 if change == "speed" else 5.7, 0.)))
            result = replay_chunks(b"".join(rows), source="manifest:casual_aral")
            self.assertEqual(result["metrics"]["movement"]["walk_segments_evaluated"], 1, change)
            self.assertEqual(result["checks"]["abs_walk_speed_within_cap"]["pass"], not change, change)

    def test_aral_correction_on_unfinished_pursuit_keeps_the_walk_clock(self):
        # 8454884c #7388..89, #7421, #7472. The intervening fix is on
        # the old path. Supply a 20 Hz clock and a measured final position.
        for change in ("", "order", "anchor", "off_path", "reached", "reverse", "speed"):
            with self.subTest(change=change):
                actor = bytearray(hero(440, 1504, 1, 20))
                struct.pack_into(">f", actor, HERO_MOVE_SPEED_OFFSET, 6.3)
                order = bytes.fromhex("14c102591b3d192e1f4111d2f001")
                fix = bytes.fromhex("000005e0c1223de741135c870000")
                extension = bytes.fromhex("14c0b775cd3d192e1f410f999f01")
                if change == "off_path":
                    fix = struct.pack(">Iff", 1504, -10.14, 9.6)
                rows = [frame(*self.scene[1:]), frame(0., 0x3f3, actor)]
                if change != "order":
                    rows.append(frame(40., 0x3f9, order))
                if change != "anchor":
                    rows.append(frame(40., 0x42e, bytes.fromhex("000005e0c1407d9b4114d1d10000")))
                rows.extend([
                    frame(40.3, 0x42e, fix),
                    frame(40.6 if change == "reached" else 40.5, 0x3f9,
                          order if change == "reverse" else extension),
                    frame(41., 0x42e, struct.pack(">Iff", 1504, -4.6 if change == "speed" else -5.9, 9.)),
                ])
                result = replay_chunks(b"".join(rows), source="manifest:casual_aral")
                self.assertEqual(result["metrics"]["movement"]["walk_segments_evaluated"], 1)
                for name in ("walk_speed_excess_lt_10pct", "abs_walk_speed_within_cap"):
                    self.assertEqual(result["checks"][name]["pass"], not change)

    def test_turning_pursuit_requires_matching_owner_orders_fixes_and_attack(self):
        ev = wire.AralEvidence([self.scene], {1503: 440, 3779: 287})
        ev.sides[1503] = 2
        first = (40., 20., 0., "042E", 5.)
        fix = (41., 16., 1., "042E", 5.)
        last = (42., 12., 1., "042E", 5.)
        moves = [(40., 0x3f9, 10., 3.), (41.5, 0x3f9, 5., 0.)]
        records = [
            frame(0., wire.OP_MATCH_SETTINGS, wire.MATCH_VIEWER.pack(1503, wire.ARAL_MODE, 2)),
            frame(40., 0x3f9, struct.pack(">BfffB", 19, 10., 0., 3., 1)),
            frame(40., 0x42e, struct.pack(">Iff", 1503, 20., 0.)),
            frame(41., 0x42e, struct.pack(">Iff", 1503, 16., 1.)),
            frame(41.5, 0x3f9, struct.pack(">BfffB", 19, 5., 0., 0., 1)),
            frame(42., 0x3fa, struct.pack(">IIfff", 1503, 3779, 12., 0., 1.)),
            frame(42., 0x42e, struct.pack(">Iff", 1503, 12., 1.)),
            frame(42., 0x415, struct.pack(">IIB", 1503, 3779, 9)),
        ]

        def accepts(packets, middle=fix):
            with patch.object(ev, "owner_stream", return_value=b"".join(packets)):
                return ev.turning_pursuit(None, 1503, 19, moves, first, middle, last)

        self.assertTrue(accepts(records))
        for j in range(len(records)):
            self.assertFalse(accepts(records[:j] + records[j+1:]), j)
        self.assertFalse(accepts(records[:4] + [frame(41.25, 0x3fb, struct.pack(">I", 1503))] + records[4:]))
        self.assertFalse(accepts(records[:-1] + [frame(42., 0x415, struct.pack(">IIB", 1503, 3778, 9))]))
        outside = records.copy()
        outside[3] = frame(41., 0x42e, struct.pack(">Iff", 1503, 16., 2.))
        self.assertFalse(accepts(outside, (41., 16., 2., "042E", 5.)))

    def test_rally_pursuit_requires_a_continuing_path_between_equal_pulses(self):
        from verify_wire_contract import AralEvidence
        # Inara, b98d3255 #17472..18701. The replay advances at 20 Hz.
        def label(tick):
            return struct.unpack(">f", struct.pack(">f", tick / 20))[0]
        for change in ("", "caster", "grant", "duration", "late", "move", "order", "pursuit"):
            ev = AralEvidence([self.scene], {1503: 245 if change == "caster" else 440})
            pulses = [(0, label(18), 0x43e, self.grant(1503, 1503, 1164, 8.)),
                      (0, label(23 if change == "late" else 22), 0x43e,
                       self.grant(1503, 1503, 1164, 7. if change == "duration" else 8., 43))]
            ev.observe(pulses, 0)
            if change != "grant":
                ev.observe(pulses, 1)
            moves = [(label(13 if change == "move" else 16), 0x3f8, 10., 11.)]
            if change == "order":
                moves.append((label(19), 0x3f9, 10., 11.))
            start = label(22 if change == "pursuit" else 21)
            self.assertEqual(ev.rally_pursuit(1503, moves, 1., start), not change, change)


    def test_hidden_chargers_requires_the_same_live_grant_at_reveal(self):
        from verify_wire_contract import AralEvidence, MATCH_VIEWER, ARAL_MODE, OP_MATCH_SETTINGS
        # ff8a37e1 #62051 and #73938..39. Model a reveal 2.5 s into the sprint.
        for change in ("", "item", "activation", "source", "duration", "end", "hash", "visibility",
                       "restore", "missing", "remaining", "expired", "fog", "definition"):
            with self.subTest(change=change), TemporaryDirectory() as tmp:
                ev = AralEvidence([self.scene], {})
                ev.viewer, ev.viewer_team = 1500, 1
                ev.sides.update({1500: 1, 1502: 2})
                ev.hidden.add(1502)
                ev.lost_sight[1502] = 3. if change == "fog" else 1.
                item = bytes.fromhex("000005de000001ea000007d90000")
                ev.observe([(0, 0., 0x43d, item)], 0)
                if change == "item":
                    ev.equipment[1502][2009] = 489
                owner = frame(0., OP_MATCH_SETTINGS, MATCH_VIEWER.pack(1502, ARAL_MODE, 2))
                if change != "activation":
                    owner += frame(2., 0x44c, bytes.fromhex("000005de000007d9ffffffff00000000000000000200"))
                grant = bytearray.fromhex("000005de000005de4200000033240119000000000000")
                if change in ("source", "duration", "definition"):
                    grant[{"source": 7, "duration": 8, "definition": 15}[change]] ^= 1
                owner += frame(2., 0x43e, bytes(grant))
                if change == "end":
                    owner += frame(3., 0x445, struct.pack(">II", 1502, 0x3324))
                at = 5. if change == "expired" else 4.5
                rows = [(0, at, 0x42e, struct.pack(">Iff", 1502, 10., 2.))]
                if change != "missing":
                    rows.append((0, at, 0x43e, self.grant(1502, 1502, 281, .55 if change == "remaining" else .5,
                                                          0x3324 + (change == "restore"))))
                rows.append((0, at, 0x42b, struct.pack(">I4B", 1502, 1, 1, change != "visibility", 0)))
                root = Path(tmp)
                seats = root / "outcome-seats"
                seats.mkdir()
                viewer = root / "live.vgr"
                viewer.write_bytes(b"".join(frame(*row[1:]) for row in rows))
                (seats / "1502.vgr").write_bytes(owner)
                hashes = [""] * 6
                hashes[0] = hashlib.sha256(viewer.read_bytes()).hexdigest()
                hashes[2] = "" if change == "hash" else hashlib.sha256(owner).hexdigest()
                (seats / "index.json").write_text(json.dumps(dict(viewer=1500, seat_sha256=hashes)))
                ev.recover_sprint(viewer, rows, 0)
                self.assertEqual(ev.sprint_distance(1502, 1., 6.), 0. if change else 7.5)

    def test_hidden_sprint_history_only_crosses_an_unbroken_masked_checkpoint(self):
        from verify_wire_contract import AralEvidence, MATCH_VIEWER, ARAL_MODE

        # A 282 cast at 839.65 spans the seek at 840. The owner was
        # last hidden at 838.25, before the seat's six player declarations.
        header = MATCH_VIEWER.pack(1503, ARAL_MODE, 1)
        for change in ("", "viewer", "team", "chunk", "gap", "roster", "visible", "no loss", "scene"):
            spawn = bytearray(hero(269, 1502, 2, 19))
            spawn[714], spawn[723] = 1, 15
            spawn[722] = int(change == "visible")
            previous = 82 if change == "chunk" else 83
            when = struct.unpack(">f", struct.pack(">f", 839.9 if change == "gap" else 839.95))[0]
            new = MATCH_VIEWER.pack(1500 if change == "viewer" else 1503, ARAL_MODE, 2 if change == "team" else 1)
            rows = [
                (previous, 830., 0x3e9, header),
                (previous, 830., 0x3f3, hero(269, 1502, 2, 19)),
                (previous, 838.25, 0x42b, struct.pack(">I4B", 1502, 1, 1, change == "no loss", 0)),
                (previous, when, 0x41d, bytes(14)),
                *[(84, 840., 0x3ee, bytes(216))] * (5 if change == "roster" else 6),
                (84, 840., 0x3e9, new),
                (84, 840., 0x46f, bytes(70) if change == "scene" else self.scene[3]),
                (84, 840., 0x3f3, bytes(spawn)),
                (84, 840., 0x470, b"\0"),
            ]
            ev = AralEvidence(rows, {})
            for i in range(len(rows)):
                ev.observe(rows, i)
            self.assertEqual(ev.lost_sight, {} if change else {1502: 838.25}, change)

    def sprint_views(self, item, sequence, rows, change, *, lane=None):
        from verify_wire_contract import AralEvidence, MATCH_VIEWER, ARAL_MODE, OP_MATCH_SETTINGS
        ev = AralEvidence([self.scene], {})
        ev.viewer, ev.viewer_team = 1500, 1
        ev.sides.update({1500: 1, 1502: 2, 1504: 2, 1505: 2})
        ev.equipment[1502][2006] = 499 if change == "item" else item
        ev.hidden.update((1502, 1504))
        ev.lost_sight.update({1502: 2.5 if change == "fog" else 1., 1504: 1.})
        activation = frame(2., 0x44c, struct.pack(">III8xH", 1502, 2006, 0xffffffff, 0x200))
        streams = {}
        for actor in (1502, 1504, 1505):
            data = frame(0., OP_MATCH_SETTINGS, MATCH_VIEWER.pack(actor, ARAL_MODE, 2))
            data += frame(0., 0x3f3, hero(440, 1502, 2, 17))
            if lane:
                data += frame(1., 0x3f2, lane)
                if change == "destroyed" and actor == 1505:
                    data += frame(1.5, OP_DESTROY_ENTITY, struct.pack(">I", 4000))
            if change == "order" and actor == 1505:
                sequence = sequence.replace(struct.pack(">Bff", 35, -17., 6.5),
                                            struct.pack(">Bff", 35, -16., 6.5))
            streams[actor] = data + activation + sequence
        if change == "missing":
            del streams[1504]
        if change == "disagree":
            streams[1505] = streams[1505][:-1]
        if change == "cancel":
            streams[1502] += frame(3., 0x445, struct.pack(">II", 1502, 42))
        with patch.object(ev, "owner_stream", side_effect=lambda _, actor: streams.get(actor)):
            ev.recover_sprint(None, rows, 0)
        return ev.sprint_intervals

    def test_split_sprint_requires_a_witnessed_same_tick_self_grant(self):
        # ff8a37e1 #17048..49, #62051 and b98d3255 #29166..67.
        for item, df, duration in [(489, 280, 2.), (490, 281, 3.)]:
            for change in ("", "item", "fog", "missing", "disagree", "cancel", "duration",
                           "source", "late", "unknown", "sight", "early"):
                if df == 280:
                    seq = frame(2., 0x3f2, self.spawn(288, 0))
                    seq += frame(2., 0x43e, self.grant(4000, 4000, 124, -1., 44))
                    seq += frame(2., 0x3f8, struct.pack(">Bff", 17, 1., 1.))
                else:
                    seq = frame(2., 0x43e, self.grant(1501, 1501, 61, 2.2, 44))
                if change == "unknown":
                    seq += frame(2., 0x416, bytes(17))
                grant = self.grant(1502, 1504 if change == "source" else 1502, df,
                                   1. if change == "duration" else duration)
                seq += frame(2.05 if change == "late" else 2., 0x43e, grant)
                at = 3. if change == "early" else 6.
                rows = [(0, at, 0x42e, struct.pack(">Iff", 1502, 1., 1.)),
                        (0, at, 0x42b, struct.pack(">I4B", 1502, 1, change != "sight", 1, 0))]
                intervals = self.sprint_views(item, seq, rows, change)
                self.assertEqual(intervals[1502], set() if change else {(2., 2. + duration, df)},
                                 (df, change))

    def test_journey_activation_across_two_orders_requires_one_shared_waypoint(self):
        # ff8a37e1 #62051, Kindred 280. An unrelated order is not proof.
        for change in ("", "item", "fog", "missing", "disagree", "cancel", "point",
                       "source", "slot", "padding", "duration", "clock", "nan"):
            seq = frame(2., 0x3f8, struct.pack(">Bff", 18 if change == "slot" else 17, 3., 1.))
            order = struct.pack(">Bff", 28,
                                math.nan if change == "nan" else 3., 1. + (change == "point"))
            seq += frame(2., 0x3f8, order + bytes([change == "padding"]) + bytes(4))
            seq += frame(2.05 if change == "clock" else 2., 0x43e, self.grant(
                1502, 1504 if change == "source" else 1502, 280, 1. if change == "duration" else 2.))
            rows = [(0, 6., 0x42e, struct.pack(">Iff", 1502, 1., 1.)),
                    (0, 6., 0x42b, struct.pack(">I4B", 1502, 1, 1, 1, 0))]
            intervals = self.sprint_views(489, seq, rows, change)
            self.assertEqual(intervals[1502], set() if change else {(2., 4., 280)}, change)

    def test_journey_across_different_waypoints_requires_three_matching_lane_views(self):
        # Kindred 280 +50672, entity manifest 489. ARAL 1103a103
        # owner #52517..20, allies #52516..19 and #52507..10.
        for change in ("", "item", "missing", "order", "disagree", "destroyed",
                       "owned", "template", "slot", "duration", "cancel", "fog", "source"):
            with self.subTest(change=change):
                lane = self.spawn(301 if change == "template" else 289, 1502 if change == "owned" else 0)
                seq = frame(2., 0x3f8, struct.pack(">Bff", 17, 0., 5.))
                seq += frame(2., 0x3f8, struct.pack(">Bff", 36 if change == "slot" else 35, -17., 6.5))
                seq += frame(2., 0x43e, self.grant(1502, 1504 if change == "source" else 1502,
                                                  280, 1. if change == "duration" else 2.))
                rows = [(0, 6., 0x42e, struct.pack(">Iff", 1502, 1., 1.)),
                        (0, 6., 0x42b, struct.pack(">I4B", 1502, 1, 1, 1, 0))]
                intervals = self.sprint_views(489, seq, rows, change, lane=lane)
                self.assertEqual(intervals[1502], set() if change else {(2., 4., 280)})

    def test_chargers_across_allied_sight_requires_complete_masks_and_independent_walk(self):
        # ff8a37e1 #6165..72 and #73938..39. Mirror the sight channels for team two.
        for change in ("", "item", "fog", "missing", "disagree", "cancel", "source",
                       "duration", "actor", "channel", "mask", "walk", "nan", "tick", "grant"):
            with self.subTest(change=change):
                sequence = b""
                for channel in (0, 1, 3, 4, 5, 6, 7):
                    mask = int(channel == 1 and change != "mask")
                    body = struct.pack(">I4B", 1502 if change == "actor" else 1504,
                                       2 if change == "channel" and channel == 3 else channel, 1, mask, 0)
                    sequence += frame(2., 0x42b, body)
                sequence += frame(2., 0x3f8, struct.pack(">Bff", 17 if change == "walk" else 31,
                                                         math.nan if change == "nan" else 5., 2.))
                grant = self.grant(1502, 1504 if change == "source" else 1502,
                                   280 if change == "grant" else 281, 2. if change == "duration" else 3.)
                sequence += frame(2.05 if change == "tick" else 2., 0x43e, grant)
                rows = [(0, 6., 0x42e, struct.pack(">Iff", 1502, 33., 5.)),
                        (0, 6., 0x42b, struct.pack(">I4B", 1502, 1, 1, 1, 0))]
                intervals = self.sprint_views(490, sequence, rows, change)
                self.assertEqual(intervals[1502], set() if change else {(2., 5., 281)})

    def test_war_treads_requires_each_staggered_reveal_and_tick_remainder(self):
        # 8454884c #94356..64 includes the lane grant as well as heroes.
        for change in ("", "item", "fog", "missing", "disagree", "cancel", "handle",
                       "remaining", "lane", "tick", "sight", "source"):
            seq = frame(2., 0x43e, self.grant(1502, 1502, 61, 2.2, 41))
            for actor, handle in [(4000, 43), (1502, 42), (1504, 44)]:
                seq += frame(2., 0x43e, self.grant(actor, 1502, 282, 3., handle))
            at, later = struct.unpack(">ff", struct.pack(">ff", 4.9, 5. if change == "tick" else 4.95))
            rows = [(0, at, 0x42e, struct.pack(">Iff", 1502, 10., 2.)),
                    (0, at, 0x43e, self.grant(1502, 1502, 282, .2 if change == "remaining" else .1)),
                    (0, at, 0x43e, self.grant(4000, 1502, 282, .1, 45 if change == "lane" else 43)),
                    (0, at, 0x42b, struct.pack(">I4B", 1502, 1, 1, 1, 0)),
                    (0, later, 0x42e, struct.pack(">Iff", 1504, 11., 2.)),
                    (0, later, 0x43e, self.grant(1504, 1504 if change == "source" else 1502,
                                               282, .05, 45 if change == "handle" else 44)),
                    (0, later, 0x42b, struct.pack(">I4B", 1504, 1, change != "sight", 1, 0))]
            intervals = self.sprint_views(497, seq, rows, change)
            for actor, end in [(1502, at), (1504, later)]:
                self.assertEqual(intervals[actor], set() if change else {(2., end, 282)}, change)

    def test_owner_war_treads_predicts_only_a_witnessed_sprint(self):
        from verify_wire_contract import AralDeparture, AralEvidence

        for change in ("", "aligned", "owner", "item", "duration", "reveal", "handle", "time", "padding"):
            ev = AralEvidence([self.scene], {})
            ev.equipment[1500][2005] = 490 if change == "item" else 497
            activation = bytes.fromhex("000005dc000007d5ffffffff000000000000000002")
            activation += {"aligned": b"\0", "padding": b"\1"}.get(change, b"")
            rows = [
                (0, 239., 0x44c, activation),
                (0, 239., 0x43e, self.grant(1500, 1500, 62 if change == "reveal" else 61, 2.2, 2869)),
                (0, 239., 0x3f8, bytes.fromhex("1f4077dbfc4014c8c4")),
                (0, 239., 0x43e, self.grant(2816, 1500, 282, 3., 16438)),
                (0, 239.05 if change == "time" else 239., 0x43e,
                 self.grant(1500, 1501 if change == "owner" else 1500, 282,
                            2. if change == "duration" else 3., 16438 if change == "handle" else 16442)),
            ]
            boost = AralDeparture()
            if ev.owner_war_treads(rows, 4):
                boost.apply(16442, 282, 239., 3.)
            self.assertEqual(boost.distance(239., 243.), 9. if change in ("", "aligned") else 0., change)

    def test_expired_solo_war_treads_requires_three_matching_seats(self):
        from unittest.mock import patch
        from verify_wire_contract import AralEvidence, MATCH_VIEWER, ARAL_MODE, OP_MATCH_SETTINGS

        # ff8a37e1 #78343, owner-only 282 following the 61 grant.
        activation = frame(2., 0x44c, bytes.fromhex("000005de000007d6ffffffff00000000000000000200"))
        first = frame(2., 0x43e, bytes.fromhex("000005de000005de4066000018cb003d000000000000"))
        speed = frame(2., 0x43e, bytes.fromhex("000005de000005de42000000dacb011a000000000000"))
        for change in ("", "viewer", "missing", "item", "order", "handle", "cancel", "early", "source"):
            ev = AralEvidence([self.scene], {})
            ev.viewer, ev.viewer_team = 1500, 1
            ev.sides.update({1500: 1, 1502: 2, 1504: 2, 1505: 2})
            ev.equipment[1502][2006] = 490 if change == "item" else 497
            ev.hidden.add(1502)
            ev.lost_sight[1502] = 1.
            streams = {}
            for actor in (1502, 1504, 1505):
                viewer = 1502 if change == "viewer" and actor == 1504 else actor
                data = frame(0., OP_MATCH_SETTINGS, MATCH_VIEWER.pack(viewer, ARAL_MODE, 2))
                pair = first + speed
                if actor == 1505:
                    if change == "order":
                        pair = speed + first
                    if change == "source":
                        pair = first + frame(2., 0x43e, self.grant(1502, 1505, 282, 3., 0xdacb))
                    if change == "handle":
                        pair = first + frame(2., 0x43e, self.grant(1502, 1502, 282, 3., 0xdacc))
                streams[actor] = data + activation + pair
            if change == "missing":
                del streams[1504]
            if change == "cancel":
                streams[1502] += frame(4., 0x445, struct.pack(">II", 1502, 0xdacb))
            at = 4.5 if change == "early" else 6.
            rows = [(0, at, 0x42e, struct.pack(">Iff", 1502, 10., 2.)),
                    (0, at, 0x42b, struct.pack(">I4B", 1502, 1, 1, 1, 0))]
            with patch.object(ev, "owner_stream", side_effect=lambda _, actor: streams.get(actor)):
                ev.recover_sprint(None, rows, 0)
            self.assertEqual(ev.sprint_intervals[1502], set() if change else {(2., 5., 282)}, change)

    def test_hidden_sprints_require_matching_activations_durations_and_reveals(self):
        from verify_wire_contract import AralEvidence, MATCH_VIEWER, ARAL_MODE, OP_MATCH_SETTINGS
        # Self activation in ff8a37e1 #17048..49, team grant order in
        # 8454884c #94356..64. Replay both views with their original handles.
        for team in (False, True):
            mutations = ["", "owner", "hash", "viewer", "item", "handle", "action",
                         "duration", "source", "visibility", "fog", "cancel"]
            mutations += ["restore", "remaining", "ally", "missing"] if team else ["slot", "early"]
            for change in mutations:
                with self.subTest(team=team, change=change), TemporaryDirectory() as tmp:
                    ev = AralEvidence([self.scene], {})
                    ev.viewer, ev.viewer_team = 1502, 1
                    ev.sides.update({1501: 2, 1503: 1 if change == "ally" else 2, 1502: 1})
                    ev.hidden.add(1501)
                    ev.lost_sight[1501] = 2.5 if change == "fog" else 1.
                    ev.equipment[1501][2005] = 499 if change == "item" else (497 if team else 489)
                    owner = frame(0., OP_MATCH_SETTINGS,
                                  MATCH_VIEWER.pack(1501, ARAL_MODE, 1 if change == "owner" else 2))
                    owner += frame(0., 0x3f3, hero(440, 1501, 2, 17))
                    if change != "action":
                        owner += frame(2., 0x44c, struct.pack(">III8xH", 1501,
                                       2006 if change == "handle" else 2005, 0xffffffff, 0x200))
                    if team:
                        owner += frame(2., 0x43e, self.grant(1501, 1501, 61, 2.2))
                        owner += frame(2., 0x43e, self.grant(3300, 1501, 282, 3., 43))
                        owner += frame(2., 0x43e, self.grant(1503, 1501, 282, 3., 44))
                    else:
                        owner += frame(2., 0x3f8, struct.pack(">Bff", 16 if change == "slot" else 17, 5., 2.))
                    duration = 1. if change == "duration" else (3. if team else 2.)
                    owner += frame(2., 0x43e, self.grant(1501, 1502 if change == "source" else 1501,
                                                        282 if team else 280, duration, 45))
                    if change == "cancel":
                        owner += frame(3., 0x445, struct.pack(">II", 1501, 45))
                    at = 3.5 if change == "early" else 4.
                    rows = [(0, at, 0x42e, struct.pack(">Iff", 1501, 10., 2.))]
                    if team:
                        for recipient, handle in [(1501, 45), (1503, 44), (3300, 43)]:
                            if change == "missing" and recipient == 1503:
                                continue
                            grant = self.grant(recipient, 1501, 282, 1.05 if change == "remaining" else 1.,
                                               handle + (change == "restore"))
                            rows.append((0, at, 0x43e, grant))
                    rows.append((0, at, 0x42b, struct.pack(">I4B", 1501, 1, 1, change != "visibility", 0)))
                    root = Path(tmp)
                    seats = root / "outcome-seats"
                    seats.mkdir()
                    viewer = root / "live.vgr"
                    viewer.write_bytes(b"".join(frame(*r[1:]) for r in rows))
                    (seats / "1501.vgr").write_bytes(owner)
                    hashes = [""] * 6
                    hashes[1] = "" if change == "hash" else hashlib.sha256(owner).hexdigest()
                    hashes[2] = "" if change == "viewer" else hashlib.sha256(viewer.read_bytes()).hexdigest()
                    (seats / "index.json").write_text(json.dumps(dict(viewer=1502, seat_sha256=hashes)))
                    ev.recover_sprint(viewer, rows, 0)
                    self.assertEqual(ev.sprint_distance(1501, 1., 6.), 0. if change else (6. if team else 4.))
                    self.assertEqual(ev.sprint_distance(1503, 2.5, 3.), 1.5 if team and not change else 0.)
                    self.assertEqual(ev.sprint_distance(1501, 4., 6.), 0.)

    def test_orphan_breakdown_retains_duplicate_and_unseen_advisories(self):
        from verify_wire_contract import buff_lifecycle_check
        end = struct.pack(">II", 1500, 42)
        result = buff_lifecycle_check([(0, 0., 0x43e, self.grant(1500, 1500, 747, 4.4)),
                                       (0, 1., 0x445, end), (0, 1., 0x445, end),
                                       (0, 60., 0x445, struct.pack(">II", 1501, 42))])
        self.assertEqual(result["orphan_cancels_by_last_definition"], {"747": 1, "unseen": 1})
        self.assertIn("orphan_cancels=2", result["value"])
        self.assertTrue(result["advisory"])


    @staticmethod
    def at_tick(tick):
        return struct.unpack(">f", struct.pack(">f", tick/20))[0]

    def test_aral_only_enemy_fog_masks_checkpoint_coordinates(self):
        from verify_wire_contract import AralEvidence
        e = AralEvidence([self.scene], {})
        e.viewer_team = 1
        body = bytearray(hero(259, 1501, 2, 17))
        body[714], body[723] = 1, 15
        self.assertTrue(e.masked_spawn(body))
        for offset in (722, 730):
            body[offset] = 1
            self.assertFalse(e.masked_spawn(body))
            body[offset] = 0
        e.viewer_team = 2
        self.assertFalse(e.masked_spawn(body))

    def test_war_treads_caster_before_allies_requires_three_matching_seats(self):
        from verify_wire_contract import AralEvidence, ARAL_MODE, MATCH_VIEWER, OP_MATCH_SETTINGS
        # Team grants in 8454884c #94356..64. In 1105a105 a creep is gone
        # when the owner is revealed, but all three hero handles survive.
        for change in ("", "slot", "duration", "wrong owner", "visibility", "handle",
                       "ally seat", "missing", "cancel", "item"):
            ev = AralEvidence([self.scene], {})
            ev.viewer, ev.viewer_team = 1504, 2
            ev.sides.update({1500: 1, 1501: 1, 1502: 1, 1504: 2})
            ev.hidden.add(1502)
            ev.lost_sight[1502] = 1.
            ev.equipment[1502][2006] = 499 if change == "item" else 497
            owner = frame(0., OP_MATCH_SETTINGS, MATCH_VIEWER.pack(1502, ARAL_MODE, 1))
            owner += frame(0., 0x3f3, hero(406, 1502, 1, 18))
            owner += frame(2., 0x44c, struct.pack(">III8xH", 1502, 2006, 0xffffffff, 0x0200))
            owner += frame(2., 0x43e, self.grant(1502, 1502, 61, 2.2, 14))
            owner += frame(2., 0x3f8, struct.pack(">Bff", 17 if change == "slot" else 18, 1., 2.))
            owner += frame(2., 0x43e, self.grant(3402, 1502, 282, 3., 15))
            streams = {}
            for actor in (1502, 1501, 1500):
                g = self.grant(actor, 1502, 282, 3., actor+10)
                streams[actor] = frame(2., 0x43e, g)
                owner += streams[actor]
            if change == "cancel":
                owner += frame(3., 0x445, struct.pack(">II", 1501, 1511))
            streams[1502] = owner
            if change == "ally seat":
                streams.pop(1500)
            rows = [(0, 4., 0x42e, struct.pack(">Iff", 1502, 1., 2.))]
            for actor in (1500, 1501, 1502):
                if change == "missing" and actor == 1501:
                    continue
                rows.append((0, 4., 0x43e, self.grant(actor, 1501 if change == "wrong owner" else 1502,
                                                      282, .95 if change == "duration" else 1.,
                                                      actor+10+(change == "handle"))))
            rows.append((0, 4., 0x42b, struct.pack(">I4B", 1502, 2, 1, change != "visibility", 0)))
            with patch.object(ev, "owner_stream", side_effect=lambda path, a: streams.get(a)):
                ev.recover_sprint(None, rows, 0)
            for actor in (1500, 1501, 1502):
                self.assertEqual(ev.sprint_distance(actor, 2., 4.), 0. if change else 6., change)

    def test_hidden_ally_sprint_needs_the_wearer_all_three_seats_and_exact_restore(self):
        from verify_wire_contract import AralEvidence, ARAL_MODE, MATCH_VIEWER, OP_MATCH_SETTINGS
        # 8454884c #94356..64 includes the wearer's 61, lane recipients
        # and a three-second 282 on a teammate with its own handle.
        for change in ("", "item", "owner", "ally", "other seat", "different grant", "cancel",
                       "late loss", "sight", "wrong caster", "wrong handle", "timer",
                       "viewer activation", "viewer grant", "viewer handle", "viewer reveal",
                       "wearer sight", "chunk"):
            ev = AralEvidence([self.scene], {})
            ev.viewer, ev.viewer_team = 1500, 1
            ev.sides.update({1500: 1, 1501: 2, 1502: 2, 1504: 2})
            ev.hidden.update((1501, 1502))
            ev.lost_sight.update({1501: 2.5 if change == "late loss" else 1., 1502: 2.5})
            ev.equipment[1502][2006] = 490 if change == "item" else 497
            activation = struct.pack(">III8xH", 1502, 2006, 0xffffffff, 0x0200)
            reveal = self.grant(1502, 1502, 61, 2.2, 14)
            wearer = self.grant(1502, 1502, 282, 3., 15)
            streams = {}
            for actor in (1501, 1502, 1504):
                stream = frame(0., OP_MATCH_SETTINGS, MATCH_VIEWER.pack(actor, ARAL_MODE, 2))
                stream += frame(2., 0x44c, activation) + frame(2., 0x43e, reveal)
                stream += frame(2., 0x43e, wearer)
                handle = 17 if actor == 1504 and change == "different grant" else 16
                stream += frame(2., 0x43e, self.grant(1501, 1502, 282, 3., handle))
                if change == "cancel":
                    stream += frame(3., 0x445, struct.pack(">II", 1501, handle))
                streams[actor] = stream
            for key, seat in (("owner", 1502), ("ally", 1501), ("other seat", 1504)):
                if change == key:
                    streams.pop(seat)
            restore = self.grant(1501, 1504 if change == "wrong caster" else 1502, 282,
                                 .95 if change == "timer" else 1., 16 + (change == "wrong handle"))
            if change == "viewer handle":
                ev.equipment[1502][2007] = 497
                activation = struct.pack(">III8xH", 1502, 2007, 0xffffffff, 0x0200)
            if change == "viewer reveal":
                reveal = self.grant(1502, 1502, 61, 2.2, 19)
            rows = [(0, 2., 0x44c, b"" if change == "viewer activation" else activation),
                    (0, 2., 0x43e, reveal),
                    (0, 2., 0x43e, b"" if change == "viewer grant" else wearer),
                    (0, 3., 0x42e, struct.pack(">Iff", 1501, 1., 2.)),
                    (0, 3., 0x42b, struct.pack(">I4B", 1501, 1, 1, change != "sight", 0)),
                    (0, 4., 0x42e, struct.pack(">Iff", 1502, 2., 3.)),
                    (int(change == "chunk"), 4., 0x43e, restore),
                    (0, 4., 0x42b, struct.pack(">I4B", 1502, 1, 1, change != "wearer sight", 0))]
            with patch.object(ev, "owner_stream", side_effect=lambda path, a: streams.get(a)):
                ev.recover_sprint(None, rows, 3)
            self.assertEqual(ev.sprint_distance(1501, 1., 5.), 0. if change else 3., change)
            self.assertEqual(ev.sprint_distance(1504, 1., 5.), 0.)


    def test_carried_stop_needs_the_grumpjaw_pair_and_same_position(self):
        from verify_wire_contract import AralEvidence
        # Kindred 847/848, 1104a104 Grumpjaw carries Tony on the next tick.
        for change in ("", "actor", "source", "cast", "pair", "duration", "handle",
                       "late", "position", "stale", "ally", "cancel", "death"):
            tick = struct.unpack(">f", struct.pack(">f", 3.1 if change == "late" else 3.05))[0]
            rows = [self.scene,
                    (0, 3., 0x415, struct.pack(">IIB", 1504, 1505, 1 if change == "cast" else 3)),
                    (0, 3., 0x43e, self.grant(1504, 1504, 846 if change == "pair" else 847, 3., 55)),
                    (0, 3., 0x43e, self.grant(1505, 1503 if change == "source" else 1504, 848,
                                             2. if change == "duration" else 3., 55 if change == "handle" else 56)),
                    (0, tick, 0x41d, struct.pack(">IfBB4x", 1504, -50., 2, 0)),
                    (0, tick, 0x415, struct.pack(">IIB", 1504, 1505, 2)),
                    (0, tick, 0x3fb, struct.pack(">IfffB", 1505, 1., .037, 2., 0))]
            if change == "cancel":
                rows.insert(-3, (0, 3., 0x445, struct.pack(">II", 1505, 56)))
            if change == "death":
                rows.insert(-3, (0, 3., 0x430, struct.pack(">II6x", 1504, 1505)))
            e = AralEvidence(rows, {1504: 397 if change == "actor" else 396})
            e.sides = {1504: 1, 1505: 1 if change == "ally" else 2}
            positions = {1504: (2. if change == "stale" else 2.5, 1., 3. if change == "position" else 2., "042E")}
            self.assertEqual(e.devour_arrival(rows, len(rows)-1, positions), not change, change)

            rows.insert(1, (0, 1.5 if change == "stale" else 2.5, 0x403,
                            struct.pack(">Iffff", 1504, 16., 1., .037, 3. if change == "position" else 2.)))
            rows[-1:] = [
                (0, tick, 0x43e, self.grant(1505, 1504, 32, .1, 57)),
                (0, tick, 0x43e, self.grant(1505, 1504, 22, .1, 58)),
                (0, tick, 0x42e, struct.pack(">Iff", 1505, 1., 2.)),
            ]
            heroes = {1504: dict(slot=20), 1505: dict(slot=21)}
            self.assertEqual(e.devour_stun_anchor(rows, len(rows)-1, heroes), not change, change)
            if not change:
                for extra in [(0, 2.75, 0x3f9, bytes([20]) + bytes(15)),
                              (0, 2.75, 0x403, struct.pack(">Iffff", 1504, 15., 1., .037, 2.))]:
                    altered = rows[:2] + [extra] + rows[2:]
                    self.assertFalse(e.devour_stun_anchor(altered, len(altered)-1, heroes))
                for stun in [(1505, 1504, 22, .1, 57), (1505, 1504, 22, .2, 58),
                             (1505, 1504, 32, .1, 58), (1505, 1503, 22, .1, 58)]:
                    rows[-2] = (0, tick, 0x43e, self.grant(*stun))
                    self.assertFalse(e.devour_stun_anchor(rows, len(rows)-1, heroes), stun)


    def test_catherine_chase_stop_requires_face_swing_and_both_reveals(self):
        for selector, expected in [(9, True), (10, True), (8, False)]:
            e, rows = self.evidence(242, [
                (1., 0x3fb, struct.pack(">I3fB", 1500, 1., 0., 2., 0)),
                (1., 0x3fa, struct.pack(">II3f", 1500, 1501, 1., 0., 2.)),
                (1., 0x415, struct.pack(">IIB", 1500, 1501, selector)),
                (1., 0x43e, self.grant(1500, 1500, 61, 2.2)),
                (1., 0x43e, self.grant(1500, 1500, 66, 2.2, 43))])
            self.assertEqual(e.attack_stop(rows, 1), expected)
            self.assertFalse(e.attack_stop(rows[:-1], 1))

    def test_cast_and_face_anchors_require_immediate_exact_witnesses(self):
        from verify_wire_contract import AralEvidence
        anchor = (1., 0x042E, struct.pack(">Iff", 1500, 1., 2.))
        face = (1., 0x03FA, struct.pack(">IIfff", 1500, 1501, 1., 0., 2.))
        play = (1., 0x0416, struct.pack(">IfffB", 1500, 7., 0., 1., 1))
        reveal = (1., 0x043E, bytes.fromhex("000005dc000005dc406600000033003d"))
        for order, after, expected in [
            (face, reveal, True), ((.95, *face[1:]), reveal, False),
            ((1., 0x03FA, struct.pack(">IIfff", 1500, 1501, 1., 0., 2.1)), reveal, False),
            (play, reveal, True), (play, (1., 0x043E, self.grant(1500, 1501, 61, 2.2)), False),
            (play, (1., 0x043E, self.grant(1500, 1500, 62, 2.2)), False),
        ]:
            with self.subTest(order=order, after=after):
                e, r = self.evidence(418, [order, anchor, after])
                self.assertEqual(e.face_anchor(r, 2) or e.cast_anchor(r, 2), expected)
                other = AralEvidence(r[1:], e.templates)
                self.assertFalse(other.face_anchor(r, 2) or other.cast_anchor(r, 2))

    def test_aral_correction_tracks_only_live_self_departure_grants(self):
        # Respawn pulses game 0 #12340, platform b98d3255 #3050.
        def drift(definition, duration, distance, *, source=1500, instance=42, cancel=False):
            actor = bytearray(hero(245, 1500, 1, 16))
            struct.pack_into(">f", actor, HERO_MOVE_SPEED_OFFSET, 4.)
            data = frame(*self.scene[1:]) + frame(0., 0x3f3, actor)
            data += frame(2., 0x43e, self.grant(1500, source, definition, duration, instance))
            if cancel:
                data += frame(2., 0x445, struct.pack(">II", 1500, instance))
            data += frame(2., 0x3f8, struct.pack(">Bff", 16, 20., 0.))
            data += frame(3., 0x42e, struct.pack(">Iff", 1500, distance, 0.))
            with TemporaryDirectory() as tmp:
                path = Path(tmp) / "aral.vgr"
                path.write_bytes(data)
                return verify_replay(path)["checks"]["hero_no_oscillation_or_large_042e_drift"]["pass"]

        for definition, duration, distance in [(253, 5., 5.845), (254, 20., 7.9)]:
            self.assertTrue(drift(definition, duration, distance))
            self.assertFalse(drift(definition, duration, distance + 1.5))
            self.assertFalse(drift(definition, duration, distance, cancel=True))
            self.assertFalse(drift(definition, duration, distance, source=1501))
            self.assertFalse(drift(definition, duration, distance, instance=0))
            self.assertFalse(drift(definition, duration + 1., distance))

    def test_platform_tail_is_local_decaying_and_does_not_stack(self):
        for source, duration, distance in [(1500, 20., 2.5), (1501, 20., 0.), (1500, 21., 0.)]:
            grant = self.grant(1500, source, 254, duration)
            e, _ = self.evidence(420, [(0., 0x043E, grant), (1., 0x043E, grant)])
            self.assertAlmostEqual(e.action_distance(1500, 16., 21.), distance)
            self.assertEqual(e.action_distance(1500, 21., 30.), 0.)

    def test_opening_seek_needs_the_live_platform_pulse_and_remaining_timer(self):
        # ARAL 1102a102, Fortress has 3.9 base + 0.5 travel + 1.7 Packmates.
        # The pre-step sample at 19.95 is 2.5 seconds past the last stop.
        def check(*, source=1500, timer=16., handle=42, distance=22.75,
                  cancel=False, pulse=True, flat=2.2, mode=self.scene[3],
                  controller=True, dismiss=True):
            def spawn(x):
                body = bytearray(hero(259, 1500, 1, 16))
                struct.pack_into(">f", body, 18, x)
                struct.pack_into(">3f", body, HERO_MOVE_SPEED_OFFSET, 3.9, flat, 0.)
                return bytes(body)

            rows = [frame(0., 0x046F, mode), frame(0., 0x03F3, spawn(63.))]
            if controller:
                rows.append(frame(0., 0x043F, self.grant(1500, 1500, 254, 20.) + struct.pack(">H16x", 1)))
            if pulse:
                rows.append(frame(16., 0x043E, self.grant(1500, source, 254, 20., 43)))
            if cancel:
                rows.append(frame(17., 0x0445, struct.pack(">II", 1500, 43)))
            rows.extend([frame(17.45, 0x042E, struct.pack(">Iff", 1500, 63., 0.)),
                         frame(17.5, 0x03F8, struct.pack(">Bff", 16, 30., 0.))])
            seek = [frame(20., 0x046F, mode), frame(20., 0x03F3, spawn(63. - distance)),
                    frame(20., 0x043E, self.grant(1500, source, 254, timer, handle))]
            if dismiss:
                seek.append(frame(20., 0x0470, b"\0"))
            with TemporaryDirectory() as tmp:
                files = [Path(tmp) / name for name in ("0.vgr", "1.vgr")]
                for path, chunk in zip(files, (rows, seek)):
                    path.write_bytes(b"".join(chunk))
                with patch("verify_wire_contract.resolve_vgr_files", return_value=("manifest:casual_aral", files)):
                    result = verify_replay(Path(tmp))
            return result["checks"]["abs_walk_speed_within_cap"]["pass"]

        self.assertTrue(check())
        for changes in [dict(source=1501), dict(timer=20.), dict(timer=15.95),
                        dict(handle=43), dict(handle=44), dict(cancel=True), dict(pulse=False),
                        dict(controller=False), dict(dismiss=False),
                        dict(mode=bytes(69)), dict(flat=.5), dict(flat=3.7),
                        dict(distance=24.)]:
            with self.subTest(**changes):
                self.assertFalse(check(**changes))

    def test_attack_anchor_requires_both_self_reveals(self):
        for actor, selector, df, allowed in [(1500, 10, 66, True), (1501, 10, 66, False),
                                              (1500, 5, 66, False), (1500, 10, 61, False)]:
            e, r = self.evidence(243, [
                (1., 0x0415, struct.pack(">IIB", 1500, 1501, selector)),
                (1., 0x042E, struct.pack(">Iff", 1500, 1., 2.)),
                (1., 0x043E, self.grant(1500, 1500, 61, 2.2)),
                (1., 0x043E, self.grant(1500, actor, df, 2.2, 43)),
            ])
            self.assertEqual(e.attack_anchor(r, 2), allowed)

    def test_slide_landing_requires_endpoint_speed_and_first_step(self):
        move = struct.pack(">IffffB", 1500, 13., 6., 0., 2., 1)
        e, _ = self.evidence(273, [(1., 0x0403, move)])
        step = struct.unpack(">f", struct.pack(">f", 1.05))[0]
        self.assertTrue(e.landing(1500, step, 1.5, 6., 2., 5.53))
        for a, t, x, d in [(1501, step, 6., 5.53), (1500, step, 6.1, 5.53),
                           (1500, step, 6., 5.86), (1500, 1., 6., 5.53)]:
            self.assertFalse(e.landing(a, t, 1.5, x, 2., d))

    def test_sight_anchor_requires_hidden_enemy_and_viewer_sight_gain(self):
        from verify_wire_contract import AralEvidence, MATCH_VIEWER, ARAL_MODE, OP_MATCH_SETTINGS
        for side, hidden, viewer, mask, expected in [
            (2, 0, 1, 1, True), (1, 0, 1, 1, False), (2, 1, 1, 1, False),
            (2, 0, 2, 1, False), (2, 0, 1, 0, False),
        ]:
            records = [(0, 0., OP_MATCH_SETTINGS, MATCH_VIEWER.pack(1500, ARAL_MODE, 1)), self.scene,
                       (0, 0., 0x03F3, hero(245, 1501, side, 17)),
                       (0, .5, 0x042B, struct.pack(">I4B", 1501, 1, 1, hidden, 0)),
                       (0, 1., 0x042E, struct.pack(">Iff", 1501, 1., 2.)),
                       (0, 1., 0x042B, struct.pack(">I4B", 1501, viewer, 1, 4, mask))]
            e = AralEvidence(records, {})
            for i in range(5):
                e.observe(records, i)
            self.assertEqual(e.sight_anchor(records, 4), expected)

    def test_chase_stop_needs_matching_face_swing_and_both_reveals(self):
        for x, target, selector, df, expected in [
            (1., 1501, 11, 66, True), (1.1, 1501, 11, 66, False), (1., 1500, 11, 66, False),
            (1., 1501, 3, 66, False), (1., 1501, 11, 61, False),
        ]:
            e, r = self.evidence(256, [
                (1., 0x03FB, struct.pack(">IfffB", 1500, 1., 0., 2., 0)),
                (1., 0x03FA, struct.pack(">IIfff", 1500, 1501, x, 0., 2.)),
                (1., 0x0415, struct.pack(">IIB", 1500, target, selector)),
                (1., 0x043E, self.grant(1500, 1500, 61, 2.2)),
                (1., 0x043E, self.grant(1500, 1500, df, 2.2, 43)),
            ])
            self.assertEqual(e.attack_stop(r, 1), expected)

    def test_alpha_followup_needs_slow_on_play_target(self):
        for target, df, expected in [(1501, 691, True), (1500, 691, False), (1501, 690, False)]:
            e, r = self.evidence(268, [
                (1., 0x0415, struct.pack(">IIB", 1500, 1501, 3)),
                (1., 0x042E, struct.pack(">Iff", 1500, 0., 1.)),
                (1., 0x043E, self.grant(1500, 1500, 61, 2.2)),
                (1., 0x043E, self.grant(1500, 1500, 66, 2.2, 43)),
                (1., 0x0445, struct.pack(">II", 1500, 12)),
                (1., 0x043E, self.grant(target, 1500, df, 1.5, 44)),
            ])
            self.assertEqual(e.attack_anchor(r, 2), expected)

    def test_polite_company_requires_the_allied_speed_and_health_grants(self):
        for team, speed, df, expected in [(1, 3.1, 632, True), (2, 3.1, 632, False),
                                           (1, -1., 632, False), (1, 3.1, 631, False)]:
            e, _ = self.evidence(279, [
                (0., 0x03F3, hero(279, 1500, 1, 16)),
                (0., 0x03F3, hero(245, 1501, team, 17)),
                (1., 0x041C, struct.pack(">IIf4B", 1501, 0xffffffff, speed, 18, 1, 0, 0)),
                (1., 0x043E, self.grant(1501, 1500, df, 2.)),
                (1., 0x043E, self.grant(1501, 1501, 21, 2., 43)),
            ])
            self.assertEqual(bool(e.sprints[1501]), expected)


    def test_expired_war_treads_requires_all_three_synchronized_seats(self):
        # 8454884c #94356..64 includes lane units in the group.
        for change in ("", "item", "late", "early", "ally", "missing", "seat", "handle", "cancel"):
            e, _ = self.evidence(244, [])
            e.viewer, e.viewer_team = 1500, 1
            team = (1502, 1504, 1505)
            e.sides.update(dict.fromkeys(team, 2))
            e.equipment[1502][2006] = 497 + (change == "item")
            e.lost_sight.update(dict.fromkeys(team, 1.))
            if change == "late":
                e.lost_sight[1505] = 2.5
            streams = {}
            for a in team:
                viewer = 1502 if change == "seat" else a
                data = frame(0., wire.OP_MATCH_SETTINGS, wire.MATCH_VIEWER.pack(viewer, wire.ARAL_MODE, 2))
                data += frame(0., 0x3f3, hero(275, 1502, 2, 17))
                data += frame(2., 0x44c, struct.pack(">III8xH", 1502, 2006, 0xffffffff, 0x200))
                data += frame(2., 0x43e, self.grant(1502, 1502, 61, 2.2, 41))
                for handle, dest in enumerate((2001, 1504, 1505, 1502), 42):
                    if dest == 1505 and change == "ally":
                        continue
                    if a == 1504 and change == "handle":
                        handle += 10
                    data += frame(2., 0x43e, self.grant(dest, 1502, 282, 3., handle))
                if change == "cancel":
                    data += frame(3., 0x445, struct.pack(">II", 1504, 43))
                if a != 1505 or change != "missing":
                    streams[a] = data
            with patch.object(e, "owner_stream", side_effect=lambda _, actor: streams.get(actor)):
                e.expired_team_sprint(None, 1504, 4.5 if change == "early" else 6.)
            for a in team:
                self.assertEqual(e.sprint_distance(a, 1., 6.), 0. if change else 9., change)

    def test_expired_war_treads_only_credits_named_heroes_between_lane_grants(self):
        # 8454884c #94356..64. The other ally can witness without receiving.
        for change in ("", "missing", "cancel", "witness", "duration", "target", "handle", "source"):
            e, _ = self.evidence(244, [])
            e.viewer, e.viewer_team = 1500, 1
            team = (1502, 1504, 1505)
            e.sides.update(dict.fromkeys(team, 2))
            e.equipment[1502][2006] = 497
            e.lost_sight.update(dict.fromkeys(team, 1.))
            streams = {}
            for a in team:
                data = frame(0., wire.OP_MATCH_SETTINGS, wire.MATCH_VIEWER.pack(a, wire.ARAL_MODE, 2))
                data += frame(2., 0x44c, struct.pack(">III8xH", 1502, 2006, 0xffffffff, 0x200))
                data += frame(2., 0x43e, self.grant(1502, 1502, 61, 2.2, 41))
                for handle, dest in enumerate((2001, 2002, 1502, 1504, 2003), 42):
                    if dest == 1504:
                        if change == "target":
                            dest = 1505
                        if change == "handle":
                            handle = 44
                        if change == "witness" and a == 1505:
                            handle += 10
                    data += frame(2., 0x43e, self.grant(
                        dest, 1505 if change == "source" else 1502, 282, 2. if change == "duration" else 3., handle))
                if change == "cancel":
                    data += frame(3., 0x445, struct.pack(">II", 1504, 45))
                if a != 1505 or change != "missing":
                    streams[a] = data
            with patch.object(e, "owner_stream", side_effect=lambda _, actor: streams.get(actor)):
                e.expired_team_sprint(None, 1504, 6.)
            for a in team:
                self.assertEqual(e.sprint_distance(a, 1., 6.), 0. if change or a == 1505 else 9., change)

    def test_hidden_uppercut_requires_victim_wire_and_measured_knockaway(self):
        # Ability__Tony__C, KNOCKAWAY_DISTANCE and KNOCKAWAY_STUN_DURATION.
        for change in ("", "viewer", "missing", "caster", "indicator", "warning", "damage",
                       "time", "stun", "rate", "distance", "origin", "landing", "cancel"):
            e, _ = self.evidence(244, [])
            e.templates.update({1505: 397 + (change == "caster"), 1504: 396})
            e.sides[1504], e.viewer_team = 1, 2
            e.hidden.add(1504)
            e.lost_sight[1504] = 1.
            e.children[40009] = (1505, 398 + (change == "indicator"), 1.)
            hit = self.hit(1504, 1505, -330., 5, 0)
            rows = [(0, 1., 0x43e, self.grant(40009, 1505, 867, .7 if change == "warning" else .8)),
                    (0, 1., 0x41e, hit),
                    (1, 1.5, 0x42e, struct.pack(">Iff", 1504, 9. + 2*(change == "landing"), 0.)),
                    (1, 1.5, 0x42b, struct.pack(">I4B", 1504, 2, 1, 1, 0))]
            t = 1.05 if change == "time" else 1.
            data = frame(0., wire.OP_MATCH_SETTINGS, wire.MATCH_VIEWER.pack(1504 + (change == "viewer"),
                                                                            wire.ARAL_MODE, 1))
            anchor = frame(t, 0x42e, struct.pack(">Iff", 1504, 1., 0.))
            data += frame(t, 0x43e, self.grant(1504, 1505, 22, .4 if change == "stun" else .2998)) + anchor
            if change != "cancel":
                data += frame(t, 0x43c, struct.pack(">II", 1504, 0))
            data += frame(t, 0x403, struct.pack(">IffffB", 1504, 32. + (change == "rate"),
                                                9. + (change == "distance"), 0., 0., 1)) + anchor
            data += frame(t, 0x41e, self.hit(1504, 1505, -331., 5, 0) if change == "damage" else hit)
            with patch.object(e, "owner_stream", return_value=None if change == "missing" else data):
                ok = e.hidden_uppercut(None, rows, 2, 1504, .75, (-float(change == "origin"), 0.),
                                       lambda lo, hi: 4*(hi-lo))
            self.assertEqual(bool(ok), not change, change)

    def test_recovery_after_charge_needs_the_midflight_stun_and_return_route(self):
        for change in ("", "stun", "duration", "missing", "axis", "start", "time", "stop"):
            at = self.at_tick
            e, rows = self.evidence(268, [
                (1., 0x43e, self.grant(1500, 1500, 693, .2)),
                (1., 0x403, struct.pack(">IffffB", 1500, 50., 10., 0., 0., 0)),
                (1., 0x42e, struct.pack(">Iff", 1500, 0., 0.)),
                (at(21), 0x43e, self.grant(1500, 1501, 23 if change == "stun" else 22,
                                           .25 if change == "duration" else .5)),
                (at(21), 0x42e, struct.pack(">Iff", 1500, 2.5, 0.)),
                (at(31 + (change == "time")), 0x42e, struct.pack(">Iff", 1500, 9.6, float(change == "axis"))),
            ])
            rows.append((0, at(33), 0x3fb, struct.pack(">IfffB", 1500, 9.2, 0., float(change == "stop"), 0)))
            if change == "missing":
                rows[4] = (0, at(21), 0xffff, b"")
            self.assertEqual(e.charge_recovery(rows, 6, 1500, at(21), (2.5 + (change == "start"), 0.)),
                             not change, change)

    def test_pursuit_counts_the_first_step_only_on_a_verified_two_leg_walk(self):
        e, _ = self.evidence(244, [])
        start = (1., 0., 0., "042E", 4.)
        for change in ("", "goal", "turn", "speed", "start", "extra"):
            end = (1.5, wire.binary32(1.79), wire.binary32(.2), "042E", 5. if change == "speed" else 4.)
            orders = [(self.at_tick(21 + (change == "start")), 0x3f9, 1.79 + (change == "turn"), 0.),
                      (1.5, 0x3f9, 1.79 + (change == "goal"), 4.)]
            if change == "extra":
                orders.insert(1, (1.3, 0x3f8, 2., 1.))
            self.assertEqual(e.waypoint_turn(orders, start, end, 0.), not change, change)

    def test_alpha_charge_needs_the_timed_grant_and_measured_midpoint(self):
        # ff8a37e1 #10507..09. The mode-zero charge lasts four ticks.
        def check(*, template=268, source=1500, definition=693, duration=.2, speed=50.,
                  anchor=1500, mode=0, prior=5., end=10., tick=22):
            e, _ = self.evidence(template, [
                (1., 0x43e, self.grant(1500, source, definition, duration)),
                (1., 0x403, struct.pack(">IffffB", 1500, speed, 10., 0., 0., mode)),
                (1., 0x42e, struct.pack(">Iff", anchor, 0., 0.)),
            ])
            return e.landing(1500, self.at_tick(tick), 1.5, end, 0., end-prior, (prior, 0.))

        self.assertTrue(check())
        for change in (dict(template=440), dict(source=1501), dict(definition=692), dict(duration=.25),
                       dict(speed=49.), dict(anchor=1501), dict(mode=1), dict(prior=4.9),
                       dict(end=10.1), dict(tick=21), dict(tick=24)):
            self.assertFalse(check(**change), change)

    def test_kick_route_needs_paired_anchors_lock_and_own_interruption(self):
        # b98d3255 #27476..80. The new route has a separate lock.
        def check(*, template=440, speed=30., anchor=0., lock=.1, source=1500,
                  interrupt=1501, definition=19, instance=43):
            e, rows = self.evidence(template, [
                (1., 0x403, struct.pack(">IffffB", 1501, speed, 3., 0., 0., 1)),
                (1., 0x42e, struct.pack(">Iff", 1501, 0., 0.)),
                (1., 0x402, struct.pack(">IffI", 1501, 10., 1., 1)),
                (1., 0x42e, struct.pack(">Iff", 1501, anchor, 0.)),
                (1., 0x43e, self.grant(1501, source, 34, lock)),
                (1., 0x43e, self.grant(1501, interrupt, definition, .5, instance)),
            ])
            return e.kick_replaces_dash(rows, 6)

        self.assertTrue(check())
        for change in (dict(template=268), dict(speed=29.), dict(anchor=.1), dict(lock=.2),
                       dict(source=1501), dict(interrupt=1500), dict(definition=20), dict(instance=42)):
            self.assertFalse(check(**change), change)

    def test_bounce_landing_requires_an_exact_in_flight_position(self):
        anchor = (1., 0x042E, struct.pack(">Iff", 1500, 0., 0.))
        e, _ = self.evidence(273, [
            (1., 0x0403, struct.pack(">IffffB", 1500, 20., 9., 0., 0., 1)), anchor,
            (1., 0x0402, struct.pack(">IffI", 1500, 10., 4.5, 1)), anchor,
        ])
        for end, prior, ok in [(1.5, (5., 0.), True), (1.5, (4., 0.), False),
                               (1.5, (5., .1), False), (1.25, (5., 0.), False)]:
            self.assertEqual(e.landing(1500, 1.25, end, 9., 0., 4., prior), ok)

    def test_delayed_control_owns_only_its_exact_third_origin(self):
        anchor = (2., 0x042E, struct.pack(">Iff", 2001, 1., 2.))
        for source, hold, x, expected in [(1500, .5, 1., True), (1501, .5, 1., False),
                                         (1500, .6, 1., False), (1500, .5, 1.1, False)]:
            e, r = self.evidence(440, [
                (2., 0x0403, struct.pack(">IffffB", 2001, 30., 4., 0., 2., 1)), anchor,
                (2., 0x0402, struct.pack(">IffI", 2001, 10., 1., 1)), anchor,
                (2., 0x043E, self.grant(2001, 1500, 34, .1)),
                (2., 0x043F, self.grant(2001, source, 23, .1, 43) + struct.pack(">Hf12x", 1, hold)),
                (2., 0x042E, struct.pack(">Iff", 2001, x, 2.)),
            ])
            self.assertEqual(e.delayed_origin(r, 7), expected)

    def test_only_independent_minion_actions_share_a_fix(self):
        anchor = (2., 0x042E, struct.pack(">Iff", 2001, 1., 2.))
        slide = (2., 0x0403, struct.pack(">IffffB", 2001, 15., 6., 0., 2., 1))
        bounce = (2., 0x0402, struct.pack(">IffI", 2001, 10., 1., 1))
        stun = (2., 0x043E, self.grant(2001, 1500, 22, .5))
        attack = (2., 0x0415, struct.pack(">IIB", 2001, 1500, 1))
        tether = (2., 0x043E, self.grant(2001, 1500, 1055, .1))
        for first, second, allowed in [(slide, bounce, True), (stun, slide, True),
                                       (slide, stun, True), (attack, tether, True),
                                       (slide, slide, False), (stun, bounce, False),
                                       (attack, stun, False)]:
            for x in (1., 1.1):
                last = (2., 0x042E, struct.pack(">Iff", 2001, x, 2.))
                e, r = self.evidence(436, [first, anchor, second, last])
                self.assertFalse(e.paired_minion(r, 2))
                self.assertEqual(e.paired_minion(r, 4), allowed and x == 1.)
        e, r = self.evidence(436, [stun, anchor, slide, anchor, bounce, anchor])
        self.assertFalse(e.paired_minion(r, 2))
        self.assertTrue(e.paired_minion(r, 4))
        self.assertFalse(e.paired_minion(r, 6))

    def test_weapon_components_are_per_victim_and_require_the_play(self):
        lance = [(1., 0x0416, struct.pack(">IfffB", 1500, 1., 0., 2., 1)),
                 (1.15, 0x043E, self.grant(1500, 1500, 741, 2.))]
        ylva = [(1.15, 0x0415, struct.pack(">IIB", 1500, 0xffffffff, 4)),
                (1.15, 0x03F2, self.spawn(438, 1500)),
                (1.15, 0x043E, self.grant(4000, 1500, 1051, -1.)),
                (1.15, 0x043E, self.grant(4000, 1500, 1052, 2., 43))]
        hit = self.hit(1501, 1500, -90., 10, 0)
        for template, rows in [(275, lance), (436, ylva)]:
            for source, events, valid in [(template, rows, True), (template, rows[1:], False),
                                          (245, rows, False), (template, rows[:-1], False)]:
                e, _ = self.evidence(source, events)
                self.assertFalse(e.weapon_hit(0, 1.2, 1500, 1501, hit))
                self.assertFalse(e.weapon_hit(0, 1.15, 1500, 1501, self.hit(1501, 1500, -90.)))
                self.assertEqual(e.weapon_hit(0, 1.15, 1500, 1501, hit), valid)
                self.assertFalse(e.weapon_hit(0, 1.15, 1500, 1501, hit))


    def test_rally_integrates_only_the_latest_active_pulse(self):
        for template, df, seconds, distance in [(440, 1164, 7., 8.75), (440, 1165, 7., 0.),
                                                 (439, 1164, 7., 0.), (440, 1164, 20., 0.)]:
            rows = [(t, 0x043E, self.grant(1501, 1500, df, seconds)) for t in (1., 1.2)]
            e, _ = self.evidence(template, rows)
            self.assertAlmostEqual(e.action_distance(1501, 1.2, 30.), distance)
            self.assertEqual(e.action_distance(1501, 0., 1.), 0.)
            self.assertEqual(e.action_distance(1500, 1.2, 30.), 0.)

    def test_red_mist_tail_needs_cancel_cooldown_and_exact_instance(self):
        for cancel, key, duration, ok in [(41, 0xF3AD2EDC, 1., True), (40, 0xF3AD2EDC, 1., False),
                                          (41, 0, 1., False), (41, 0xF3AD2EDC, 2., False)]:
            e, _ = self.evidence(260, [
                (1., 0x043E, self.grant(1500, 1500, 579, -1., 41)),
                (1., 0x043E, self.grant(1500, 1500, 580, -1.)),
                (3., 0x0445, struct.pack(">II", 1500, cancel)),
                (3., 0x0428, struct.pack(">IIfB", 1500, key, 12., 1)),
                (3., 0x0441, struct.pack(">IIf", 1500, 42, duration)),
            ])
            self.assertEqual(5 in e.tails, ok)

    def test_retail_hit_renews_a_timed_self_grant(self):
        # ff8a37e1 #5709, #5812..5815, including original record padding.
        rows = [
            (87.706, 0x043E, bytes.fromhex("000005dd000005dd48000000127b02b1000000000000")),
            (88.312, 0x041E, bytes.fromhex("000005e1000005ddc2a2363800050000000000000000")),
            (88.312, 0x0428, bytes.fromhex("000005ddb4dc2957bf8000000000")),
            (88.312, 0x041E, bytes.fromhex("000005dd000005dd412a666600050000000000000000")),
            (88.312, 0x0441, bytes.fromhex("000005dd0000127b410000000000")),
        ]
        e, _ = self.evidence(268, rows)
        self.assertEqual(e.refreshes[689], 1)
        for missing in (0, 1, 3):
            e, _ = self.evidence(268, rows[:missing] + rows[missing+1:])
            self.assertFalse(e.refreshes)

    def test_sound_barrier_countdown_requires_an_unspent_timed_award(self):
        for change in ("", "hero", "timer", "grant", "late", "impact", "credit", "school"):
            t = 5.5 if change == "late" else 2.
            timer = struct.pack(">IIf", 1500, 43 if change == "grant" else 42,
                                2.95 if change == "timer" else 3.)
            e, _ = self.evidence(244 if change == "hero" else 258, [
                (1., 0x43e, self.grant(1500, 1500, 347, 4.)),
                (t, 0x41e, self.hit(1501, 1502 if change == "impact" else 1500, -34., 5, int(change == "school"))),
                (t, 0x41e, self.hit(1501, 1500, -15., 1, 1)),
                (t, 0x41d, struct.pack(">If4B", 1500, 100., 5 if change == "credit" else 4, 0, 1, 0)),
                (t+1, 0x441, timer), (t+1, 0x441, timer),
            ])
            self.assertEqual(e.refreshes[347], int(not change), change)

    def test_earned_duration_requires_a_live_instance_and_new_award(self):
        for df, duration, cause in [
            (347, 4., (0x041D, struct.pack(">IfBBBx", 1500, 10., 4, 0, 1))),
            (21, 2., (0x041E, self.hit(1501, 1500, -60.))),
        ]:
            for ts, owner, earned, ok in [(2., 1500, True, True), (1., 1500, True, False),
                                          (6., 1500, True, False), (2., 1501, True, False),
                                          (2., 1500, False, False)]:
                change = (ts, 0x0441, struct.pack(">IIf", 1500, 42, duration))
                e, _ = self.evidence(258, [
                    (1., 0x043E, self.grant(1500, owner, df, duration)),
                    (ts, 0x041E, self.hit(1501, 1500, -40.)),
                    (ts, *cause) if earned else (ts, 0xffff, b""),
                    change, change,
                ])
                self.assertEqual(e.refreshes[df], int(ok))


    def test_barrier_award_after_countdown_still_needs_live_original_and_damage(self):
        for duration, delta, origin, expected in [(4., 2., 1500, 1), (3., 2., 1500, 0),
                                                  (4., 1., 1500, 0), (4., 2., 1501, 0)]:
            e, _ = self.evidence(258, [
                (1., 0x043E, self.grant(1500, 1500, 347, duration)),
                (2., 0x0441, struct.pack(">IIf", 1500, 42, delta)),
                (3., 0x041E, self.hit(1501, origin, -60.)),
                (3., 0x041D, struct.pack(">IfBBBx", 1500, 10., 4, 0, 1)),
                (3., 0x0441, struct.pack(">IIf", 1500, 42, 4.)),
            ])
            self.assertEqual(e.refreshes[347], expected)


    def test_bulwark_stops_dead_reckoning_before_the_blocked_step(self):
        for source, duration, expected in [(1500, .5, 0.), (1501, .5, 1.), (1500, 1., 1.)]:
            result = self.audit(268, [
                (1., 0x403, struct.pack(">I4fB", 1500, 16., 4., 0., 0., 1)),
                (1.05, 0x43e, self.grant(1500, source, 19, duration)),
                (1.25, 0x42e, struct.pack(">Iff", 1500, 0., 0.)),
                (60., 0x42e, struct.pack(">Iff", 1500, 0., 0.))])
            self.assertAlmostEqual(result["metrics"]["movement"]["hero_042e_err1_max_per_min"], expected)

    def test_aral_walk_counts_the_first_published_step_and_still_rejects_excess(self):
        for dist, valid in [(4.39, True), (4.41, False)]:
            rows = [(40., 0x42e, struct.pack(">Iff", 1500, 0., 0.)),
                    (40.1, 0x3f8, struct.pack(">Bff", 16, 10., 0.)),
                    (41.05, 0x42e, struct.pack(">Iff", 1500, dist, 0.))]
            result = self.audit(432, [(39., 0x41c, struct.pack(">IIf4B", 1500, 0xffffffff, 4., 18, 1, 0, 0))
                                      ] + rows)
            self.assertEqual(result["checks"]["walk_speed_excess_lt_10pct"]["pass"], valid)


class TimeoutCallbackTests(unittest.TestCase):
    def test_baptiste_empowered_expiration_matches_instance(self):
        # Original ARAL 06 records 6419 and 6929, 3.93 seconds apart.
        applied = bytes.fromhex("000005dc000005dc44000000142403a8000000000000")
        expired = bytes.fromhex("000005dc00001424000000000000")
        with TemporaryDirectory() as temp:
            path = Path(temp) / "timeout.vgr"
            for body, accepted in ((expired, True), (struct.pack(">II6x", 1500, 0x1425), False)):
                with self.subTest(accepted=accepted):
                    path.write_bytes(frame(0, 0x043E, applied) + frame(3.93, 0x0446, body))
                    check = verify_replay(path)["checks"]["buff_0446_never_sent"]
                    self.assertEqual(check["pass"], accepted)


class JouleBeamTests(unittest.TestCase):
    def test_aral_paid_release_needs_the_next_step_reveal_and_facing_beam(self):
        # 1102a102. The release, debit and first beam pulse are distinct
        # from the ordinary 12-tick cast-start timeline.
        for change in ("", "mode", "cost", "selector", "late", "reveal", "heading", "pulse"):
            play = 98.75
            start = play + (.1 if change == "late" else .05)
            data = b"" if change == "mode" else frame(*AralWireTests.scene[1:])
            data += frame(0, 0x3f3, hero(440, 1500, 1, 16))
            data += frame(0, 0x3f3, hero(253, 1501, 2, 17))
            data += frame(play, 0x41d, struct.pack(">IfBBB3x", 1501, -99. if change == "cost" else -100., 2, 0, 1))
            data += frame(play, 0x416, struct.pack(">I3fB", 1501, 10., 0., 3., 2 + (change == "selector")))
            data += frame(start, 0x43e, AralWireTests.grant(1501, 1501 + (change == "reveal"), 61, 2.2))
            data += frame(start, 0x419, struct.pack(">II4f", 0x3851ef78, 1501, 1., .5, 3., float(change == "heading")))
            for offset in (0, 3, 6, 10 + (change == "pulse")):
                data += frame(start + offset / 20, 0x41e, AralWireTests.hit(1500, 1501, -75.3))
            result = replay_chunks(data)["metrics"]["combat"]
            self.assertEqual(result["joule_confirmed_player_hits"],
                             3 if change == "pulse" else 0 if change else 4, change)

    @staticmethod
    def audit(*, actor=253, selector=2, pfx=0x3851EF78, angle=0., stop=None,
              last=26, word=10, same_tick=False):
        frames = [
            frame(29, 0x03F3, hero(440, 1500, 1, 14)),
            frame(29, 0x03F3, hero(actor, 1501, 2, 17)),
            frame(30, 0x0416, struct.pack(">I3fB", 1501, 10, 0, 3, selector)),
            frame(30.6, 0x0419, struct.pack(">II4f", pfx, 1501, 1, 0.5, 3, angle)),
        ]
        for tick in (0, 3, 6, 10, 13, 16, 20, 23, last):
            if tick == last and stop:
                frames.append(frame(31.8, *stop))
            damage = frame((612 + tick) / 20, 0x041E,
                           struct.pack(">IIfHB7x", 1500, 1501, -95.19, word, 1))
            frames.append(damage)
            if tick == last and same_tick:
                frames.append(damage)
        with TemporaryDirectory() as temp:
            path = Path(temp) / "beam.vgr"
            path.write_bytes(b"".join(frames))
            return verify_replay(path)["metrics"]["combat"]

    def test_only_a_matching_live_beam_can_explain_sustained_crystal_hits(self):
        result = self.audit()
        self.assertEqual(result["joule_confirmed_player_hits"], 9)
        self.assertEqual(result["orphan_player_dmg_count"], 0)
        # Item cancellation (byte 9 = is_item = 1) must not cancel Joule's ability beam.
        self.assertEqual(
            self.audit(stop=(0x043C, struct.pack(">II2B", 1501, 2, 0, 1)))[
                "orphan_player_dmg_count"
            ],
            0,
        )
        for change in (
            dict(actor=255), dict(selector=1), dict(pfx=1), dict(angle=3.14), dict(word=5),
            dict(last=27), dict(last=30), dict(same_tick=True),
            dict(stop=(0x043C, struct.pack(">II2B", 1501, 2, 1, 0))),
            dict(stop=(0x0430, struct.pack(">II6x", 1501, 1500))),
        ):
            with self.subTest(change=change):
                self.assertGreater(self.audit(**change)["orphan_player_dmg_count"], 0)


class ChargeTests(unittest.TestCase):
    def test_high_rate_requires_every_viola_spend_and_a_timed_recharge(self):
        def check(*, template=924, cast=0, duplicate=False, replenish=3.0,
                  cooldown=0x16FA5609, initial=1, mode=1):
            data = frame(0, 0x03F3, hero(template, 1502, 1, 14))
            for start, slot, marker in ((0.1, 0, cooldown), (0.35, 1, 0x13FA5150)):
                data += frame(start, 0x0416, struct.pack(
                    ">I3fB", 1502, 6.0, 0.0, 2.0, slot if slot else cast
                ))
                data += frame(start, 0x0428, struct.pack(">IIIBx", 1502, marker, 0x3E99999A, 1))
                spend = frame(start, 0x0429, struct.pack(">IIIBx", 1502, slot, initial, mode))
                data += spend * (2 if duplicate else 1)
            for slot in range(2):
                data += frame(replenish + slot * 0.25, 0x0429,
                              struct.pack(">IIIBx", 1502, slot, 2, 1))
            with TemporaryDirectory() as tmp:
                path = Path(tmp) / "notes.vgr"
                path.write_bytes(data)
                return verify_replay(path)["checks"]["charges_0429_no_spam"]

        self.assertTrue(check()["verified_note_cycles"])
        for change in (dict(template=265), dict(cast=1), dict(duplicate=True),
                       dict(replenish=2.0), dict(cooldown=0x13FA5150),
                       dict(initial=0), dict(mode=0)):
            with self.subTest(**change):
                self.assertFalse(check(**change)["pass"])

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
    def gauntlet(self, *, owner=257, omit=None, mutate=None, delay=1.1, repeat=None, destroy=False):
        # ARAL 04 #22520..22709. Use tick labels for the local manifest.
        fixture = (Path(__file__).resolve().parents[1]
                   / "crates/game/src/modes/aral/fixtures/ardan_gauntlet.tsv")
        packets = {}
        for line in fixture.read_text(encoding="utf8").splitlines()[1:]:
            _, number, op, body = line.split("\t")
            packets[int(number)] = (int(op, 16), bytes.fromhex(body))
        first = frame(0, 0x03F3, hero(owner, 1500, 1, 14))
        first += frame(0, 0x03F3, hero(257, 1501, 1, 15))
        for number in (22520, 22521, 22708, 22709):
            if number == omit:
                continue
            op, body = packets[number]
            if mutate and mutate[0] == number:
                _, offset = mutate
                body = body[:offset] + bytes([body[offset] ^ 1]) + body[offset + 1:]
            first += frame(1 if number < 22708 else 1 + delay, op, body)
            if number == 22521 and repeat == "early":
                first += frame(1.7, *packets[22520]) + frame(1.7, *packets[22521])
        first += frame(9, 0x040B, struct.pack(">I2x", 0x1787))
        if destroy:
            first += frame(9, 0x040B, struct.pack(">I2x", 0x177D))
        end = frame(30, 0x0470, b"\0")
        if repeat == "late":
            end = frame(30, *packets[22520]) + end
        return replay_chunks(first, frame(10, 0x0470, b"\0"), frame(20, 0x0470, b"\0"), end)

    def test_warning_can_end_silently_only_on_witnessed_arena_formation(self):
        key = "combat_children_and_infinite_buffs_cleaned"
        for repeat in (None, "early"):
            replay = self.gauntlet(repeat=repeat)
            self.assertTrue(replay["checks"][key]["pass"])
            combat = replay["metrics"]["combat"]
            self.assertEqual(combat["gauntlet_warnings_formed"], 1)
            self.assertEqual(combat["combat_children_without_destroy"], 1)
        explicit = self.gauntlet(omit=22708, destroy=True)
        self.assertTrue(explicit["checks"][key]["pass"])
        self.assertEqual(explicit["metrics"]["combat"]["gauntlet_warnings_formed"], 0)
        for case in (
            dict(owner=273), dict(omit=22521), dict(omit=22708), dict(omit=22709),
            dict(delay=1.05), dict(delay=1.15), dict(mutate=(22521, 7)),
            dict(mutate=(22521, 15)), dict(mutate=(22708, 115)),
            dict(mutate=(22709, 8)), dict(mutate=(22709, 15)), dict(mutate=(22709, 21)),
        ):
            with self.subTest(case=case):
                replay = self.gauntlet(**case)
                self.assertFalse(replay["checks"][key]["pass"])
                self.assertEqual(replay["metrics"]["combat"]["gauntlet_warnings_formed"], 0)
        replay = self.gauntlet(repeat="late")
        self.assertFalse(replay["checks"][key]["pass"])
        self.assertEqual(replay["metrics"]["combat"]["gauntlet_warnings_restored_late"], 1)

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
        neutral = (source.parent / "entity_template.rs").read_text(encoding="utf-8")
        ids.add(int(re.search(r"JungleMinionTreeEntRootField\s*=\s*(\d+),", neutral)[1]))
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


def replay_chunks(*chunks, source="manifest:5v5_bots_solo"):
    with TemporaryDirectory() as temp:
        paths = []
        for index, data in enumerate(chunks):
            path = Path(temp) / f"{index}.vgr"
            path.write_bytes(data)
            paths.append(path)
        with patch(
            "verify_wire_contract.resolve_vgr_files", return_value=(source, paths)
        ):
            return verify_replay(Path(temp))


def checkpoint_metrics(first, second, source="manifest:5v5_bots_solo"):
    return replay_chunks(first, second, source=source)["metrics"]["movement"]


class NativeWalkClockTests(unittest.TestCase):
    def test_fold_spire_requires_a_single_anchored_cast_and_the_release_tick(self):
        from verify_wire_contract import spire_resume
        # Fold, 370.45. 8033dd36 #8050..63 has the same stop and release,
        # with the retail correction following the point play.
        sample = [
            (0, 1., 0x3fb, bytes.fromhex("000005e140b3e9bd3be7a8f840866d55000000000000")),
            (0, 1., 0x42e, bytes.fromhex("000005e140b3e9bd40866d55")),
            (0, 1., 0x416, bytes.fromhex("000005e1bf03386c3be7a8f840709cab00")),
            (0, 1.0499999523162842, 0x428, bytes.fromhex("000005e159e6b9c5402ccccd0100")),
            (0, 1.100000023841858, 0x3f9, bytes.fromhex("163e52a2e63be7a8f84073cbc401")),
        ]
        def valid(rows):
            return spire_resume(rows, len(rows)-1, 1505, 0)
        self.assertTrue(valid(sample))
        for j in range(len(sample)):
            self.assertFalse(valid(sample[:j] + sample[j+1:]))
        for j, byte in [(0, 3), (1, 7), (2, 16), (3, 3), (3, 6), (3, 12), (4, 13)]:
            rows = sample.copy()
            body = bytearray(rows[j][3])
            body[byte] ^= 1
            rows[j] = (*rows[j][:3], bytes(body))
            self.assertFalse(valid(rows), (j, byte))
        self.assertFalse(valid(sample[:-1] + sample[-2:]))
        self.assertFalse(valid(sample + sample[-1:]))
        self.assertFalse(valid(sample[:3] + [(0, sample[-1][1], *sample[3][2:]), sample[-1]]))

    # c65272bb #11705, #11843, #11857, #12291..12301 and #12587..12597.
    ROUTE = bytes.fromhex("1241035c29c263e1480000000000")
    STOP = bytes.fromhex("000005ee40745e3a3d75be29c2626698000000000000")
    GOLD = bytes.fromhex("000005ee3e99999a060000000000")
    XP = bytes.fromhex("000005ee3d75c290080001000000")
    TIMES = (50.042, 50.042, 50.13421, 50.22446, 50.45147, 50.45147,
             50.55335, 50.64839, 50.74569, 50.84336, 50.93708, 51.07748)

    def audit(self, *, template=413, slot=18, route=ROUTE, xp=XP, times=TIMES,
              stop=STOP, source="raw-vgr", solo=True, paid_before_stop=False):
        mode = b"*GameMode_5v5_SoloBots*" if solo else b"*GameMode_Blitz*"
        actor = bytearray(hero(template, 1518, 1, slot))
        struct.pack_into(">3f", actor, 18, -.820055, .059996, -56.5314)
        struct.pack_into(">f", actor, 74, 3.7)

        def scene(t):
            return frame(t, 0x046F, mode.ljust(70, b"\0")) + frame(t, 0x03F3, actor)

        first = scene(40.) + frame(40., 0x0470, b"\0") + frame(49.62668, 0x03F8, route)
        start, end = self.TIMES[0], self.TIMES[-1]
        second = scene(start) + frame(start, 0x03F8, self.ROUTE[:9])
        second += frame(start, 0x0470, b"\0")
        for t in times:
            if t == end and not paid_before_stop:
                second += frame(end, 0x03FB, stop)
            second += frame(t, 0x041D, self.GOLD) + frame(t, 0x041D, xp)
        if paid_before_stop:
            second += frame(end, 0x03FB, stop)
        return checkpoint_metrics(first, second, source=source)

    def test_batched_checkpoint_keeps_the_segment_and_the_ten_percent_limit(self):
        movement = self.audit()
        self.assertEqual(movement["walk_segments_evaluated"], 1)
        self.assertEqual(movement["walk_max_excess_pct"], 9.)
        self.assertEqual(movement["walk_segments_over_10pct_fast"], 0)
        for change in (
            dict(stop=self.STOP[:4] + struct.pack(">f", 3.95) + self.STOP[8:]),
            dict(template=265), dict(slot=19), dict(solo=False),
            dict(route=b"\x13" + self.ROUTE[1:]),
            dict(route=self.ROUTE[:-1] + b"\1"),
            dict(xp=b"\0\0\x05\xef" + self.XP[4:]),
            dict(xp=self.XP[:-1] + b"\1"), dict(paid_before_stop=True),
            dict(times=self.TIMES[1:]), dict(times=self.TIMES[:5] + self.TIMES[6:]),
            dict(times=self.TIMES[:5] + self.TIMES[4:]),
            dict(times=(self.TIMES[0], *self.TIMES)),
            dict(source="manifest:5v5_bots_solo"),
        ):
            with self.subTest(change=change):
                self.assertEqual(self.audit(**change)["walk_segments_over_10pct_fast"], 1)


class RiverBoostTests(unittest.TestCase):
    # c65272bb #3449, #3457, #8189, #8207 and #8410..11.
    CHECKER = bytes.fromhex("000005f2ffffffffbc000000198500ba000000000000")
    OWNER = bytes.fromhex("000005dcffffffffbc000000198d00ba000000000000")
    NORTH = bytes.fromhex(
        "000005f2ffffffff3800000021c200bc00013f80000000000000000000000000000000000000"
    )
    RENEW = bytes.fromhex(
        "000005f2ffffffff3800000021c900bc00013f80000000000000000000000000000000000000"
    )
    INCOMING = bytes.fromhex("000005f2ffffffff45000000222600bb000000000000")
    CANCEL = bytes.fromhex("000005f2000021c2000000000000")

    def test_only_the_first_handle_cancels_renewals_and_overlaps_count_once(self):
        r = RiverBoosts()
        r.apply(5., 0x043E, self.CHECKER)
        r.apply(5., 0x043E, self.OWNER)
        r.apply(31.75, 0x043F, self.NORTH)
        r.apply(32.05, 0x043F, self.RENEW)
        self.assertAlmostEqual(r.distance(1522, 31., 33., 47., 52.), 1.5 * .8)
        self.assertEqual(r.distance(1500, 31., 33., 47., 52.), 0.)
        self.assertEqual(r.distance(1522, 31., 33., -47., -52.), 0.)
        r.end(1522, 32.1, 8649)
        self.assertAlmostEqual(r.distance(1522, 32., 33., 47., 52.), 1.5 * .55)
        actor, instance = struct.unpack_from(">II", self.CANCEL)
        r.end(actor, 32.25, instance)
        self.assertAlmostEqual(r.distance(1522, 32., 33., 47., 52.), 1.5 * .25)
        r.apply(34.95, 0x043F, self.NORTH)
        r.apply(35., 0x043E, self.INCOMING)
        r.apply(35.1, 0x043F, self.RENEW)
        self.assertAlmostEqual(r.distance(1522, 34., 36., 47., 52.), 1.5 * .05)
        r.apply(40., 0x043F, self.RENEW)
        self.assertEqual(r.distance(1522, 40., 41., 47., 52.), .75)

    def test_only_continuous_outward_river_flow_separates_from_the_walk_cap(self):
        r = RiverBoosts()
        r.apply(5., 0x43e, self.CHECKER)
        r.apply(31.75, 0x43f, self.NORTH)
        r.apply(32.05, 0x43f, self.RENEW)
        self.assertEqual(r.outward_distance(1522, 32., 32.5, 47., 51.), .75)
        for z0, z1 in [(51., 47.), (-47., -51.), (-1., 1.), (1., 1.)]:
            self.assertEqual(r.outward_distance(1522, 32., 32.5, z0, z1), 0.)
        self.assertEqual(r.outward_distance(1522, 32., 32.6, 47., 51.), 0.)
        r.apply(32.25, 0x43e, self.INCOMING)
        self.assertEqual(r.outward_distance(1522, 32., 32.5, 47., 51.), 0.)

    def test_malformed_or_unregistered_pulses_never_raise_the_speed_bound(self):
        n = self.NORTH
        for offset, replacement in (
            (4, bytes(4)), (8, b"\x38\x01"), (8, bytes(2)), (10, bytes(4)),
            (16, b"\0\x02"), (18, bytes(4)), (22, b"\x01"), (37, b"\x01"),
        ):
            with self.subTest(offset=offset):
                r = RiverBoosts()
                r.apply(5., 0x043E, self.CHECKER)
                r.apply(32., 0x043F, n[:offset] + replacement + n[offset + len(replacement):])
                self.assertEqual(r.distance(1522, 32., 33., 47., 52.), 0.)
        r = RiverBoosts()
        r.apply(5., 0x043E, self.OWNER)
        r.apply(5., 0x043E, self.CHECKER[:10] + self.OWNER[10:])
        r.apply(32., 0x043F, n)
        r.apply(33., 0x043F, n[:-1])
        r.apply(34., 0x043E, n)
        self.assertEqual(r.distance(1522, 31., 35., 47., 52.), 0.)

    def test_movement_gate_still_detects_excess_during_a_real_boost_and_a_lock(self):
        def audit(distance, boost=True, lock=False, solo=True):
            mode = b"*GameMode_5v5_SoloBots*" if solo else b"*GameMode_Blitz*"
            actor = bytearray(hero(265, 1522, 1, 17))
            struct.pack_into(">3f", actor, 18, 0., 0., 48.)
            struct.pack_into(">f", actor, 74, 4.)
            data = frame(40., 0x046F, mode.ljust(69, b"\0")) + frame(40., 0x03F3, actor)
            data += frame(40., 0x043E, self.CHECKER)
            if lock:
                data += frame(40., 0x043E, self.INCOMING)
            if boost:
                data += frame(40., 0x043F, self.NORTH)
            data += frame(41., 0x042E, struct.pack(">IffH", 1522, 0., 48. + distance, 0))
            return replay_chunks(data)["checks"]["walk_speed_excess_lt_10pct"]["pass"]

        self.assertTrue(audit(4.75))
        self.assertFalse(audit(5.3))
        self.assertFalse(audit(4.75, boost=False))
        self.assertFalse(audit(4.75, lock=True))
        self.assertFalse(audit(4.75, solo=False))


class WeaponAbilityTests(unittest.TestCase):
    DRIFT = "hero_no_oscillation_or_large_042e_drift"
    # ARAL 01 #4359..4362, #4371 and ARAL 02 #6556..6559, #6566.
    DASH = (
        (0x043F, "000005e0000005e038cc00001196003400010000000000000000000000d50000000000000000"),
        (0x040D, "000011983e3270a00000000000d51414140000000000"),
        (0x0403, "000005e042340065c0221b343d192e1f40d78f110000"),
        (0x042E, "000005e040963be43fafcabf0000"),
        (0x041E, "000005df000005e0c18a7d7c000a0000000000000000"),
    )
    RETURN = (
        (0x043F, "000005dc000005dc380000001292003400010000000000000000000000d60000000000000000"),
        (0x040D, "000012943e3270a00000000000d61010100000000000"),
        (0x0403, "000005dc420555923fa9a92b3d192e1f4009aa680000"),
        (0x042E, "000005dcc0da580040fe516b0000"),
        (0x041E, "000005df000005dcc1cf4f73000a0000000000000000"),
    )
    # ARAL 00 #25338, #25553..25560, #25566. The leap's destination
    # differs from the orbit's final anchor on 042E and 0407.
    SWEEP = (
        (0x0406, "000005dc0000000000000000000005dd00000000c19b40c23d192e1f40801aa2000000000000"),
        (0x0416, "000005dcc15764f93ac26a00409a240f050000000000"),
        (0x042E, "000005dcc19b40c240801aa20000"),
        (0x043E, "000005dc000005dc406600001bab003d000000000000"),
        (0x043E, "000005dc000005dc3a6600001bac0332000000000000"),
        (0x0445, "000005dc00001b77000000000000"),
        (0x0428, "000005dc5db5e8d741ed00000100"),
        (0x0445, "000005dc00001b79000000000000"),
        (0x0407, "000005dcc19b40c23d192e1f40801aa2000000000000"),
        (0x041E, "0000182f000005dcc3160000000a0000000000000000"),
    )

    def verify(self, packets, *, template=None, slot=None, omit=None, mutate=None, delay=0.,
               interrupt=None, late_end=False, extra=b""):
        orbit = packets == self.SWEEP
        actor = 1504 if packets == self.DASH else 1500
        slot = slot if slot is not None else (20 if actor == 1504 else 16)
        data = frame(0, 0x03F3, hero(template or (273 if orbit else 925), actor, 1, slot))
        data += frame(0, 0x03F3, hero(257, 1501, 2, 17))
        data += frame(0, 0x03F3, hero(397, 1503, 2, 19))
        for index, (op, sample) in enumerate(packets):
            if orbit and op == 0x0416:
                data += frame(1.9, 0x042E, struct.pack(">Iff2x", actor, 0., 0.))
            if index == omit:
                continue
            body = bytearray.fromhex(sample)
            if mutate and index == mutate[0]:
                body[mutate[1]] ^= 1
            t = 1. if op == 0x0406 else 2.
            if op == 0x0407 and late_end:
                t += .05
            if op == 0x041E:
                if interrupt:
                    data += frame(2., interrupt, struct.pack(">I18x", actor))
                t += delay
            data += frame(t, op, body)
        return replay_chunks(data + extra)

    def test_amael_requires_the_tracked_self_projectile_and_motion_anchor(self):
        key = "impact_crystal_ty_official"
        for packets in (self.DASH, self.RETURN):
            for delay in (0., .3):
                replay = self.verify(packets, delay=delay)
                combat = replay["metrics"]["combat"]
                self.assertEqual(combat["impact_000a_ty0_pct"], 100.)
                self.assertEqual(combat["impact_000a_amael_dash"], 1)
                self.assertEqual(combat["impact_000a_unexplained_ty0"], 0)
                self.assertTrue(replay["checks"][key]["pass"])
        for case in (
            dict(template=273), dict(slot=21), dict(delay=.35), dict(interrupt=0x0430),
            dict(interrupt=0x0432), *[dict(omit=i) for i in range(4)],
            *[dict(mutate=(0, offset)) for offset in (7, 8, 15, 17, 29, 37)],
            *[dict(mutate=(1, offset)) for offset in (4, 13, 16, 21)],
            dict(mutate=(2, 20)), dict(mutate=(3, 3)), dict(mutate=(4, 7)),
        ):
            with self.subTest(case=case):
                replay = self.verify(self.DASH, **case)
                self.assertFalse(replay["checks"][key]["pass"])
                self.assertEqual(replay["metrics"]["combat"]["impact_000a_amael_dash"], 0)

    def test_sweep_requires_matching_attachment_release_and_correction(self):
        for delay in (0., .2):
            replay = self.verify(self.SWEEP, delay=delay)
            movement = replay["metrics"]["movement"]
            self.assertEqual(movement["corr_042e_idris_exits"], 1)
            self.assertEqual(movement["corr_042e_gt5u_jumps"], 0)
            self.assertIn("042e_err>1u_max=0.0/m", replay["checks"][self.DRIFT]["value"])
            self.assertEqual(replay["metrics"]["combat"]["impact_000a_idris_sweep"], 1)
        for case in (
            dict(template=925), dict(omit=0), dict(mutate=(0, 15)), dict(mutate=(1, 16)),
            dict(mutate=(3, 7)), dict(mutate=(4, 15)), dict(mutate=(6, 4)), dict(omit=7),
            dict(mutate=(8, 3)), dict(mutate=(8, 4)), dict(late_end=True, delay=.05),
        ):
            with self.subTest(case=case):
                replay = self.verify(self.SWEEP, **case)
                movement = replay["metrics"]["movement"]
                self.assertEqual(movement["corr_042e_idris_exits"], 0)
                self.assertEqual(movement["corr_042e_gt5u_jumps"], 1)
                self.assertNotIn("042e_err>1u_max=0.0/m", replay["checks"][self.DRIFT]["value"])
                self.assertEqual(replay["metrics"]["combat"]["impact_000a_idris_sweep"], 0)
        late = self.verify(self.SWEEP, delay=.25)
        self.assertEqual(late["metrics"]["combat"]["impact_000a_unexplained_ty0"], 1)

    def test_one_credit_per_victim_preserves_the_residual_five_percent_cap(self):
        for packets in (self.SWEEP, self.DASH):
            hit = bytes.fromhex(packets[-1][1])
            duplicate = frame(2., 0x041E, hit)
            other = frame(2., 0x041E, struct.pack(">I", 1905) + hit[4:])
            crystal = frame(3., 0x041E, hit[:14] + b"\x01" + hit[15:])
            for count, passed in ((18, False), (19, True)):
                replay = self.verify(packets, extra=duplicate + other + crystal * count)
                combat = replay["metrics"]["combat"]
                self.assertEqual(combat["impact_000a_total"], 3 + count)
                self.assertEqual(combat["impact_000a_ty0"], 3)
                self.assertEqual(combat["impact_000a_unexplained_ty0"], 1)
                self.assertEqual(replay["checks"]["impact_crystal_ty_official"]["pass"], passed)


def checks(data):
    with TemporaryDirectory() as temp:
        path = Path(temp) / "live.vgr"
        path.write_bytes(data)
        return verify_replay(path)["checks"]


class ForcedMinionTests(unittest.TestCase):
    @staticmethod
    def replay(forced_at):
        # Local Blitz d4ffff7e, minion 2517: pulled forward, then walks back.
        def at(t, x):
            return frame(t, 0x042E, struct.pack(">Iff2x", 2517, x, 1.5))

        data = frame(0, 0x03F3, hero(273, 1500, 1, 16))
        for t, x in ((1., -8.), (1.05, -5.33), (1.1, -5.7)):
            if t == forced_at:
                data += frame(t, 0x0403, struct.pack(">I4fB3x", 2517, 15., -5.33, 0., 1.5, 1))
            data += at(t, x)
        return checks(data)["minion_corr_042e_no_backjump"]["pass"]

    def test_only_the_anchor_beside_a_forced_move_is_not_a_walking_step(self):
        self.assertTrue(self.replay(1.))
        self.assertFalse(self.replay(None))



def inara_spawn(x, z, flat=0.0):
    body = bytearray(hero(440, 1502, 1, 15)[:746])
    struct.pack_into(">fff", body, 18, x, 0, z)
    struct.pack_into(">ff", body, 74, 4.0, flat)
    return body


class RiseRecallWalkTests(unittest.TestCase):
    def stationary_respawn(
        self, *, op=0x0432, start=1140., prior=False, x=101., team=2,
        interrupt=False, correction=(55.740383, 22.084240), source="manifest:5v5_bots_solo",
    ):
        # Local enemy Tony, first outbound order on the checkpoint tick.
        first = frame(1130., 0x03F3, hero(925, 1500, 1, 14))
        first += frame(1130., 0x03F3, hero(397, 1505, team, 21))
        first += frame(1139.8, op, bytes.fromhex("000005e142ca000000000000c0400000000000000000"))
        order = bytes.fromhex("1542619f1441afbeec")
        if prior:
            first += frame(1139.9, 0x03F8, order)
        actor = bytearray(hero(397, 1505, team, 21))
        struct.pack_into(">fff", actor, 18, x, .06, -3.)
        struct.pack_into(">ff", actor, 74, 3.9, 1.)
        second = frame(1140., 0x03F3, actor)
        if start is not None:
            second += frame(start, 0x03F8, order)
        if interrupt:
            second += frame(1141., 0x041E, struct.pack(">IIfHB7x", 1500, 1505, -5., 5, 0))
        second += frame(1148.6, 0x03F8, struct.pack(">Bff5x", 21, 48.60535, 21.96822))
        second += frame(1148.6, 0x042E, struct.pack(">Iff2x", 1505, *correction))
        return checkpoint_metrics(first, second, source)["corr_042e_gt5u_jumps"]

    def test_stationary_respawn_requires_first_order_at_the_same_fountain_checkpoint(self):
        self.assertEqual(self.stationary_respawn(), 0)
        for case in (
            dict(op=0x0409), dict(x=100.95), dict(prior=True), dict(start=None),
            dict(start=1140.05), dict(interrupt=True), dict(team=1),
            dict(source="raw-vgr"), dict(correction=(48., 22.084240)),
        ):
            with self.subTest(case=case):
                self.assertEqual(self.stationary_respawn(**case), 1)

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

    def test_collinear_outbound_waypoint_continuation_within_homeguard_window(self):
        # very_easy Idris 1507: respawns at (101, 3), departs to mid-lane waypoint (75.25, 4.15),
        # checkpoint at (91.63, 3.42), reaches (75.25, 4.15) at +2.90s and continues straight to (15.49, 2.59).
        spawn = bytearray(hero(273, 1507, 2, 22))
        struct.pack_into(">ff", spawn, 74, 4.0, 0.0)
        first = frame(180., 0x03F3, hero(925, 1500, 1, 14))
        first += frame(180., 0x03F3, spawn)
        first += frame(187.45, 0x0409, struct.pack(">IfffB5x", 1507, 101.0, 0.0, 3.0, 1))
        first += frame(187.75, 0x0432, struct.pack(">Ifff6x", 1507, 101.0, 0.0, 3.0))
        first += frame(188.45, 0x03F8, struct.pack(">Bff5x", 22, 75.25, 4.15))
        # Exact 31 boosted steps from (101, 3) toward (75.25, 4.15) at 4.0 + 2.05 = 6.05 u/s.
        dx, dz = 75.25 - 101.0, 4.15 - 3.0
        dist = math.hypot(dx, dz)
        walked = 31 * 6.05 / 20.0
        px, pz = 101.0 + dx * walked / dist, 3.0 + dz * walked / dist
        struct.pack_into(">fff", spawn, 18, px, 0.0, pz)
        second = frame(190., 0x03F3, spawn)
        second += frame(190., 0x03F8, struct.pack(">Bff5x", 22, 75.25, 4.15))
        second += frame(192.90, 0x03F8, struct.pack(">Bff5x", 22, 15.49, 2.59))
        second += frame(198.85, 0x03F8, struct.pack(">Bff5x", 22, 48.43, 4.93))
        second += frame(199.75, 0x03F8, struct.pack(">Bff5x", 22, 32.83, 5.95))
        second += frame(199.75, 0x042E, struct.pack(">Iff2x", 1507, 47.33, 5.81))
        self.assertEqual(checkpoint_metrics(first, second)["corr_042e_gt5u_jumps"], 0)
        # Turning sharply off-ray before 5s must still be rejected.
        turned = frame(190., 0x03F3, spawn)
        turned += frame(190., 0x03F8, struct.pack(">Bff5x", 22, 75.25, 4.15))
        turned += frame(192.90, 0x03F8, struct.pack(">Bff5x", 22, 50.0, 35.0))
        turned += frame(199.75, 0x042E, struct.pack(">Iff2x", 1507, 47.33, 5.81))
        self.assertEqual(checkpoint_metrics(first, turned)["corr_042e_gt5u_jumps"], 1)



class VanguardWalkTests(unittest.TestCase):
    def test_fold_paired_vanguard_after_dismiss_only_covers_remaining_steps(self):
        karas = bytearray(hero(926, 1501, 2, 18))
        struct.pack_into(">f", karas, 74, 6.)
        start = frame(700., 0x3f3, karas) + frame(700., 0x3f3, hero(257, 1503, 2, 19))
        for change in ("", "prefix", "short", "cancel", "unpaired"):
            with self.subTest(change=change):
                data = frame(710., 0x3f3, karas)
                if change != "prefix":
                    data += frame(710., 0x470, b"\0")
                t = 710.2 if change == "short" else 710.05
                data += frame(t, 0x43e, bytes.fromhex("000005dd000005df400000003d020207"))
                if change != "unpaired":
                    data += frame(t, 0x43e, bytes.fromhex("000005dd000005df400000003d030206"))
                if change == "cancel":
                    data += frame(710.25, 0x445, struct.pack(">II", 1501, 0x3d02))
                data += frame(710.45, 0x42e, struct.pack(">Iff", 1501, 3.775, 0.))
                result = replay_chunks(start, data, source="manifest:standard_bots_solo")
                self.assertEqual(result["checks"]["abs_walk_speed_within_cap"]["pass"], not change)

    def test_fold_normal_cap_separates_only_the_paired_allied_vanguard(self):
        for change in ("", "caster", "side", "barrier", "duration", "duplicate", "late", "cancel", "distance"):
            ally = bytearray(hero(243, 1505, 2, 21))
            struct.pack_into(">f", ally, 74, 5.9)
            data = frame(660., 0x3f3, ally)
            data += frame(660., 0x3f3, hero(397 if change == "caster" else 257, 1503,
                                           1 if change == "side" else 2, 19))
            data += frame(668.75, 0x43e, bytes.fromhex("000005e1000005df4000000039d80207"))
            data += frame(668.8 if change == "late" else 668.75, 0x43e, AralWireTests.grant(
                1505, 1503, 519 if change == "barrier" else 518, 1. if change == "duration" else 2.,
                14808 if change == "duplicate" else 14809))
            if change == "cancel":
                data += frame(668.95, 0x445, struct.pack(">II", 1505, 14808))
            data += frame(669., 0x42e, struct.pack(">Iff", 1505, 10., 10.))
            data += frame(669.85, 0x3fb, struct.pack(">IfffB", 1505, 16.8 if change == "distance" else 16.715, 0., 10., 0))
            result = replay_chunks(data, source="manifest:standard_bots_solo")
            self.assertEqual(result["checks"]["abs_walk_speed_within_cap"]["pass"], not change, change)

    def test_empty_clip_needs_all_overrides_and_ends_with_the_speed_grant(self):
        for change in ("", "actor", "override", "late", "duration", "cancel", "speed"):
            actor = bytearray(hero(915 if change != "actor" else 397, 1500, 2, 16))
            struct.pack_into(">f", actor, 74, 4.8)
            data = frame(0, 0x03f3, actor)
            data += frame(42., 0x43e, bytes.fromhex("000005dc000005dc400000000e8904b8000000000000"))
            for slot in (8, 9, 10):
                data += frame(42., 0x41a, struct.pack(">IIIB", 1500, slot, 3, int(change == "override")))
            data += frame(42., 0x43e, AralWireTests.grant(1500, 1500, 1209, 1. if change == "duration" else 2., 3722))
            data += frame(42.05 if change == "late" else 42., 0x43e, AralWireTests.grant(1500, 1500, 1205, 2., 3720))
            if change == "cancel":
                data += frame(42.1, 0x445, struct.pack(">II", 1500, 3722))
            data += frame(42.5, 0x42e, struct.pack(">Iff", 1500, 10., 10.))
            data += frame(43.5, 0x3fb, struct.pack(">IfffB", 1500, 16. if change == "speed" else 15.3, 0., 10., 0))
            # Fold, Rise and Standard Blitz use the same controller sequence
            # as the final round in 8033dd36 #1941..1946.
            for mode in ("5v5_bots_solo", "standard_bots_solo", "blitz_bots_solo", "blitz_pvp_pure"):
                with self.subTest(mode=mode, change=change):
                    metrics = replay_chunks(data, source="manifest:" + mode)["metrics"]["movement"]
                    self.assertEqual(metrics["walk_segments_over_10pct_fast"], int(bool(change)))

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

    def test_stat_updates_do_not_split_a_checkpoint_dash(self):
        # At 1680 s the 20 Hz grid cannot be recovered by subtracting
        # adjacent f32 timestamps. 041C changes walking speed during flight.
        x, z = -55.73550796508789, 3.5204317569732666
        px, pz = -60.93238067626953, 3.6201484203338623
        first = frame(
            1679.7, 0x03F3, inara_spawn(px + (px - x) / 3, pz + (pz - z) / 3)
        )
        first += frame(
            1679.9, 0x0403, bytes.fromhex("000005de420a9bdbc25ef1293d75be2940614ec10000")
        )
        for update in (1680.05, 1680.10):
            second = frame(1680.0, 0x03F3, inara_spawn(px, pz))
            second += frame(
                update, 0x041C, bytes.fromhex("000005deffffffff4010800012010000000000000000")
            )
            for t, expected in ((1680.10, 0), (1680.15, 1)):
                with self.subTest(update=update, t=t):
                    landing = frame(t, 0x042E, struct.pack(">Iff2x", 1502, x, z))
                    metrics = checkpoint_metrics(first, second + landing)
                    self.assertEqual(metrics["corr_042e_gt5u_jumps"], expected)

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


class BlitzLaneArrivalTests(unittest.TestCase):
    @staticmethod
    def check(*, kind="manifest:blitz_bots_solo", slot=75, speed=3.7, owner=0xFFFFFFFF,
              template=288, goal=(19.5, 5.5), landing=188.15, order_time=188.05, extra=b"",
              order=True, route_slot=75, origin_time=188.05, pad=b""):
        # Seed 20261127, chunk 18. Exact 03F8 and 042E values, minimal
        # declaration with the native speed, owner and slot fields.
        spawn = bytearray(122)
        struct.pack_into(">III", spawn, 0, template, 0, 2383)
        struct.pack_into(">f", spawn, 52, speed)
        struct.pack_into(">IB", spawn, 112, owner, slot)
        start = frame(180, 0x03F3, hero(275, 1500, 1, 17)) + frame(180, 0x03F2, spawn)
        turn = frame(187.7, 0x042E, bytes.fromhex("0000094f419c41cb40ac223c"))
        if order:
            turn += frame(order_time, 0x03F8, struct.pack(">Bff", route_slot, *goal) + pad)
        turn += frame(origin_time, 0x042E, bytes.fromhex("0000094f419da95a40a7640e"))
        finish = frame(landing, 0x042E, bytes.fromhex("0000094f419c000040b00000"))
        with TemporaryDirectory() as temp:
            path = Path(temp) / "lane.vgr"
            path.write_bytes(start + turn + extra + finish)
            with patch("verify_wire_contract.resolve_vgr_files", return_value=(kind, [path])):
                return verify_replay(path)["checks"]["minion_corr_042e_no_backjump"]

    def test_ordered_turn_reaches_the_exact_combat_cell_on_the_declared_walk(self):
        for kind in ("manifest:blitz_bots_solo", "manifest:blitz_pvp_pure"):
            with self.subTest(kind=kind):
                self.assertTrue(self.check(kind=kind)["pass"])

    def test_wrong_actor_clock_order_or_speed_still_counts(self):
        reused = bytearray(122)
        struct.pack_into(">III", reused, 0, 287, 0, 2384)
        reused[116] = 75
        for case in (
            dict(order=False), dict(slot=74), dict(route_slot=76), dict(owner=1500),
            dict(goal=(19.501, 5.5)), dict(speed=3.3), dict(speed=float("nan")),
            dict(landing=188.10), dict(landing=188.141), dict(order_time=188.0),
            dict(kind="single-file"), dict(kind="manifest:5v5_bots_solo"),
            dict(template=335), dict(pad=b"\x01"),
            dict(extra=frame(188.1, 0x03F2, reused)),
            dict(extra=frame(188.1, 0x03F8, struct.pack(">Bff", 75, 20., 0.))),
            dict(extra=frame(188.1, 0x03FB, struct.pack(">Ifff", 2383, 19.5, 0., 5.5))),
            dict(extra=frame(188.1, 0x041C, struct.pack(">IIfBBB", 2383, 0, -2., 18, 1, 0))),
        ):
            with self.subTest(**case):
                self.assertIn("1 back-jumps", self.check(**case)["value"])


class WalkPaceTests(unittest.TestCase):
    def test_shin_slow_requires_matching_caster_rank_and_timer(self):
        body = bytearray(HERO_RANKS_OFFSET + 12)
        for rank, duration, strength in [(1, 3., .3), (4, 3., .375), (5, 3.5, .4)]:
            struct.pack_into(">3I", body, HERO_RANKS_OFFSET, 1, rank, 1)
            stats = SlowStats(body)
            self.assertEqual(stats.strength(1357, b"", 927, duration), strength)
            self.assertIsNone(stats.strength(1357, b"", 926, duration))
            self.assertIsNone(stats.strength(1357, b"", 927, 1.))


    def test_overlap_uses_strongest_until_each_expiry(self):
        slows = WalkSlows()
        slows.apply(1, 10, 1, 0.75)
        slows.apply(2, 10, 2, 0.25)
        self.assertAlmostEqual(slows.seconds(10, 13, 0), 2)
        self.assertAlmostEqual(slows.seconds(12, 13, 0), 1)
        slows.apply(3, 12, float("nan"), 0.5)
        self.assertAlmostEqual(slows.seconds(12, 13, 0), 1)

    def drift(self, packets, position, *, forced=False, source="manifest:blitz_bots_solo"):
        victim = bytearray(hero(275, 1505, 2, 22))
        caster = bytearray(hero(269, 1500, 1, 17))
        struct.pack_into(">f", victim, 74, 4.)
        struct.pack_into(">f", caster, 50, 1800.)
        move = (frame(11, 0x0403, struct.pack(">Iffff", 1505, 9., 30., 0., 0.))
                if forced else frame(11, 0x03F8, struct.pack(">Bff", 22, 30., 0.)))
        data = (frame(10, 0x03F3, caster) + frame(10, 0x03F3, victim)
                + move + packets + frame(12, 0x042E, struct.pack(">Iff", 1505, position, 0.)))
        result = replay_chunks(data, source=source)
        return len(result["metrics"]["movement"]["sample_hero_042e_err1"])

    def test_named_slow_lifecycle_and_forced_move(self):
        heavy = frame(11, 0x043E, struct.pack(">IIeIH", 1505, 1500, 1., 777, 701))
        self.assertEqual(self.drift(heavy, 0.6), 0)
        self.assertEqual(self.drift(heavy, 4.), 1)
        self.assertEqual(self.drift(heavy, 9., forced=True), 0)
        self.assertEqual(self.drift(heavy, 0.6, source="single-file"), 1)
        self.assertEqual(self.drift(heavy + frame(11, 0x043E, struct.pack(
            ">IIeIH", 1505, 1505, 2., 778, 280)), 2.6), 0)
        for opcode in (0x0445, 0x0446, 0x0441):
            mutation = struct.pack(">II", 1505, 777)
            if opcode == 0x0441:
                mutation += struct.pack(">f", 0.125)
            self.assertEqual(self.drift(heavy + frame(11.5, opcode, mutation), 2.3), 0)
        unrelated = frame(11, 0x043E, struct.pack(">IIeIH", 1505, 1500, 1., 777, 35))
        self.assertEqual(self.drift(unrelated, 0.6), 1)

    def test_caster_stat_changes_determine_slow_strength(self):
        for attribute, layer, value, mode, definition, expected in (
                (4, 0, 350., 1, 810, 1.4), (0, 1, -1000., 0, 701, 2.4),
                (0, 1, 0., 1, 701, 0.6)):
            stat = frame(11, 0x041C, struct.pack(">IIfBBB", 1500, 0xffffffff, value, attribute, layer, mode))
            grant = frame(11, 0x043E, struct.pack(">IIeIH", 1505, 1500, 1., 777, definition))
            self.assertEqual(self.drift(stat + grant, expected), 0)
            self.assertEqual(self.drift(stat + grant, 4.), 1)

    def test_crystal_start_and_explicit_compensation_do_not_stack(self):
        slows = WalkSlows()
        slows.crystal_until = 12.
        self.assertAlmostEqual(slows.seconds(11, 12, -0.6), 1.)
        self.assertAlmostEqual(slows.seconds(11, 12, 0.), 0.4)
        crystal = bytearray(117)
        struct.pack_into(">III", crystal, 0, 296, 0, 2007)
        shot = (frame(11, 0x03F2, crystal)
                + frame(11, 0x0415, struct.pack(">IIB", 2007, 1505, 0)))
        self.assertEqual(self.drift(shot, 1.6), 0)
        self.assertEqual(self.drift(shot, 4.), 1)
        compensated = frame(11, 0x041C, struct.pack(">IIfBBB", 1505, 0xffffffff, -0.6, 18, 2, 0))
        self.assertEqual(self.drift(shot + compensated, 1.6), 0)

    def test_devour_follows_carrier_and_still_flags_wrong_corrections(self):
        carrier = bytearray(hero(396, 1500, 1, 17))
        struct.pack_into(">f", carrier, 74, 4.)
        victim = hero(436, 1505, 2, 22)
        data = (frame(10, 0x03F3, carrier) + frame(10, 0x03F3, victim)
                + frame(11, 0x043E, struct.pack(">IIeIH", 1505, 1500, 3., 777, 848))
                + frame(11, 0x03F8, struct.pack(">Bff", 17, 30., 0.)))
        for x, expected in [(4., 0), (0., 1)]:
            result = replay_chunks(data + frame(12, 0x042E, struct.pack(">Iff", 1505, x, 0.)))
            self.assertEqual(len(result["metrics"]["movement"]["sample_hero_042e_err1"]), expected)


class FoldWalkTests(unittest.TestCase):
    @staticmethod
    def grant(definition, duration, *, source=1501, instance=77, time=11.):
        return frame(time, 0x043E, struct.pack(">IIeIH", 1501, source, duration, instance, definition))

    def prediction(self, packets, *, rank=2, speed=4., template=242, mode="manifest:standard_bots_solo",
                   until=12., dash=False, position=20., before_walk=b""):
        catherine = bytearray(hero(template, 1501, 1, 18))
        struct.pack_into(">f", catherine, HERO_MOVE_SPEED_OFFSET, speed)
        ringo = bytearray(hero(243, 1500, 0, 17))
        struct.pack_into(">I", ringo, HERO_RANKS_OFFSET, rank)
        walk = (frame(11, 0x0403, struct.pack(">Iffff", 1501, 9., 30., 0., 0.))
                if dash else frame(11, 0x03F9, struct.pack(">BfffB", 18, 30., 0., 0., 0)))
        # Face and release carry the same endpoint. It cannot be used as
        # the predicted origin. Deliberately miss to read the measured value.
        data = (frame(10, 0x03F3, ringo) + frame(10, 0x03F3, catherine)
                + before_walk + walk + packets
                + frame(until, 0x03FA, struct.pack(">IIfff", 1501, 1500, position, 0., 0.))
                + frame(until, 0x042E, struct.pack(">Iff", 1501, position, 0.)))
        errors = replay_chunks(data, source=mode)["metrics"]["movement"]["sample_hero_042e_err1"]
        if not errors:
            return None
        self.assertEqual(len(errors), 1)
        return errors[0]["pred"][0]

    def test_fold_homeguard_and_sprints_use_only_the_strongest_live_action(self):
        home = self.grant(253, 5.)
        self.assertEqual(self.prediction(home), 5.84)  # +2.05 fading over five seconds
        self.assertEqual(self.prediction(self.grant(253, 1.)), 4.21)
        for definition, speed in [(278, 6.), (279, 6.), (280, 6.), (281, 7.), (282, 7.)]:
            with self.subTest(definition=definition):
                self.assertEqual(self.prediction(self.grant(definition, 2.)), speed)
        sprint = self.grant(282, 3., instance=78)
        self.assertEqual(self.prediction(home + sprint), 7.)
        self.assertEqual(self.prediction(sprint, dash=True), 9.)
        self.assertEqual(self.prediction(sprint, mode="single-file"), 4.)
        self.assertEqual(self.prediction(sprint, mode="manifest:3v3_pvp_ranked"), 7.)
        self.assertIsNone(self.prediction(sprint, position=7.))
        self.assertEqual(self.prediction(sprint, position=8.01), 7.)

    def test_pursuit_attack_spends_the_stun_only(self):
        pursuit = self.grant(371, 1.5)
        self.assertEqual(self.prediction(pursuit), 6.75)
        self.assertEqual(self.prediction(pursuit, template=275), 4.)
        self.assertEqual(self.prediction(self.grant(371, 1.5, source=1500)), 4.)
        attack = frame(11.1, 0x0415, struct.pack(">IIB", 1501, 1500, 0))
        cancel = frame(11.25, 0x0445, struct.pack(">II", 1501, 77))
        self.assertEqual(self.prediction(pursuit + cancel), 4.69)
        self.assertEqual(self.prediction(pursuit + attack + cancel), 6.75)
        self.assertEqual(self.prediction(pursuit + attack + cancel, until=13.), 12.12)

    def test_achilles_shot_rank_and_remaining_time_on_fold_releases(self):
        # R1 227.20, 503.25, 829.65 and 831.30. The last walk starts
        # 0.20s into the 0.65s remaining at the 830s checkpoint.
        for rank, speed, remaining, elapsed, distance in [
            (2, 4.1, 1.5, 0.80, 2.13),
            (4, 4.6, 1.15, 1.25, 3.37),
            (5, 4.6, 2.5, 1.50, 3.45),
        ]:
            with self.subTest(rank=rank, remaining=remaining):
                slow = self.grant(380, remaining, source=1500)
                self.assertEqual(self.prediction(slow, rank=rank, speed=speed, until=11 + elapsed), distance)
        restored = self.grant(380, 0.65, source=1500, time=10.8)
        stats = frame(12.05, 0x041C, struct.pack(">IIfBBB", 1501, 0xffffffff, 1.5, 18, 1, 0))
        self.assertEqual(self.prediction(stats, before_walk=restored, rank=5, speed=4.6, until=12.1), 4.1)
        self.assertEqual(self.prediction(self.grant(380, 1., source=1500), rank=0), 4.)
        self.assertEqual(self.prediction(self.grant(380, 1.)), 4.)
        slow = self.grant(380, 0.5, source=1500, instance=78)
        self.assertEqual(self.prediction(self.grant(282, 0.5) + slow, rank=5), 3.75)

    def test_r1_knockback_preserves_achilles_deadline_on_resuming_walk(self):
        # dafbeff4. The displacement runs at 15 u/s. On landing at 502s,
        # 1.15s of the original 1.5s slow remains, followed by 0.10s at full speed.
        ringo = bytearray(hero(243, 1500, 0, 17))
        struct.pack_into(">I", ringo, HERO_RANKS_OFFSET, 4)
        catherine = bytearray(hero(242, 1501, 1, 18))
        struct.pack_into(">ff", catherine, HERO_MOVE_SPEED_OFFSET, 4.1, 0.5)
        y = 0.0070697
        walk = (
            frame(500., 0x03F3, ringo) + frame(500., 0x03F3, catherine)
            + frame(500.95, 0x03FB, struct.pack(">Ifff6x", 1501, 9.37019, y, 5.718555))
            + frame(501.20, 0x03F9, struct.pack(">BfffB", 18, 4.116103, y, 5.396218, 0))
            + self.grant(380, 1.5, source=1500, instance=13881, time=501.65)
            + frame(501.70, 0x0403, struct.pack(">IffffBB", 1501, 15., 11.324059, y, 6.253848, 1, 0))
            + frame(502., 0x03F9, struct.pack(">BfffB", 18, 4.500689, y, 5.474768, 0))
        )
        # Check the observed release and the incorrect endpoint predicted
        # without the slow. Neither 03FA may seed its own 042E prediction.
        for x, z, count in [(7.976301, 5.871605, 0), (5.611, 5.602, 1)]:
            release = frame(503.25, 0x03FA, struct.pack(">IIfff2x", 1501, 1500, x, y, z))
            correction = frame(503.25, 0x042E, struct.pack(">Iff", 1501, x, z))
            result = replay_chunks(walk + release + correction, source="manifest:standard_bots_solo")
            errors = result["metrics"]["movement"]["sample_hero_042e_err1"]
            self.assertEqual(len(errors), count)
            if count:
                self.assertEqual(tuple(errors[0]["pred"]), (7.98, 5.87))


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
        boosts = ActionBoosts()
        boosts.apply(101, 254, 15, 20)
        self.assertAlmostEqual(boosts.distance(15, 35), 24.5)
        boosts.apply(101, 254, 30, 20)
        self.assertAlmostEqual(boosts.distance(30, 40), 1.53125)
        self.assertEqual(boosts.distance(35, 40), 0)

    def test_speed_uses_the_maximum_and_stops_at_each_deadline(self):
        boosts = ActionBoosts()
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
        boosts = ActionBoosts()
        boosts.apply(1, 256, 15, 1.5)
        boosts.apply(2, 21, 15, 10)
        self.assertEqual(boosts.distance(15, 25), 0)

    def test_portal_and_sigil_decay_once_across_a_seek_and_cross_in_flight(self):
        boosts = ActionBoosts()
        boosts.apply(20, 706, 15, 1)
        boosts.apply(21, 713, 15, 2)
        # 2.4 * (1 - t) crosses 1.5 * (1 - t / 2) after 6/11 seconds.
        self.assertAlmostEqual(boosts.distance(15, 18), 1.5 + 0.9 * 3 / 11)
        boosts.apply(21, 713, 16, 1)
        self.assertAlmostEqual(boosts.distance(16, 18), 0.375)
        self.assertEqual(boosts.distance(17, 18), 0)
        boosts.apply(22, 706, 18, 0.5)
        self.assertAlmostEqual(boosts.distance(18, 19), 0.3)
        boosts.apply(22, 706, 18, 0)
        self.assertEqual(boosts.distance(18, 19), 0)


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

    def audit(self, rows, passes, *, template=397, armor=0.0):
        tower = bytearray(120)
        struct.pack_into(">III", tower, 0, 339, 0, 2102)
        tower[116] = 32
        victim = bytearray(hero(template, 1506, 1, 17))
        struct.pack_into(">f", victim, 294, 9.0)
        struct.pack_into(">f", victim, 50, 300.0)
        struct.pack_into(">f", victim, 190, armor)
        start = int(min(rows) // 10) * 10
        data = frame(start, 0x03F2, tower)
        data += frame(start, 0x03F3, victim)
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



    def test_vanguard_explains_a_delayed_turret_opener_only_during_its_lifetime(self):
        # Rise, 366.20 grant. The first launch hits 1.35s later and
        # leaves 113.3221 shield. The two measured HP hits match 1.625/2.25.
        def rows(*, duration=2.0, source=1506, definition=518, balance=113.3221):
            return {
                366.2: (0x043E, struct.pack(">IIeIH6x", 1506, source, duration, 995, definition)),
                # Same f32 frame as the 043E.
                366.200001: self.shield(176.25),
                367.25: self.shot(5462),
                367.55: self.shield(balance),
                368.2: self.shield(0.0),
                368.25: self.shot(5469),
                368.45: self.hit(102.257843),
                369.25: self.shot(5473),
                369.55: self.hit(141.587784),
                370.25: self.shot(5482),
                370.75: self.hit(137.496933),
            }
        self.audit(rows(), True, template=257)
        for change in (dict(source=1500), dict(definition=519), dict(balance=113.5),
                       dict(duration=1.0)):
            self.audit(rows(**change), False, template=257)
        self.audit({**rows(), 366.5: (0x0445, struct.pack(">II6x", 1506, 995))},
                   False, template=257)

    def test_tower_weapon_gain_during_windup_changes_only_subsequent_shots(self):
        # Rise turret gains ten weapon power while preparing its first launch.
        def rows(*, gain=10, when=784, shooter=2102, victim=1506):
            swing = 0x0415, struct.pack(">IIB5x", shooter, victim, 0)
            upgrade = 0x041C, struct.pack(">IIfBBB7x", 2102, 0xFFFFFFFF, gain, 4, 1, 0)
            return {
                783.85: swing,
                when: upgrade,
                784.05: self.shot(9268),
                784.1: self.shield(537.265686),
                784.55: self.shield(314.867157),
                784.85: swing,
                785.05: self.shot(9282),
                785.25: self.hit(371.1651),
                786.05: self.shot(9296),
                786.35: self.hit(513.920898),
                787.05: self.shot(9311),
                787.35: self.hit(513.920898),
            }
        self.audit(rows(), True, armor=66.368011)
        for change in (dict(gain=9), dict(when=783.8), dict(shooter=2103), dict(victim=1500)):
            self.audit(rows(**change), False, armor=66.368011)
        self.audit(rows(), False, armor=60.0)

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

    def test_cross_hero_absorption_needs_armor_and_all_three_ramped_hits(self):
        # One turret switches from a shielded hero (85 armor) to Grace
        # (140.01 armor, 8% passive and an additional 40% during her guard).
        tower = bytearray(120)
        struct.pack_into(">III", tower, 0, 300, 0, 2102)
        tower[116] = 32

        def spawn(template, actor, slot, level, base, bonus):
            body = bytearray(hero(template, actor, 1, slot))
            struct.pack_into(">f", body, 294, level)
            struct.pack_into(">3f", body, 190, base, bonus, 0)
            return 0x03F3, body

        def level(a):
            return 0x0434, struct.pack(">II6x", a, 1)

        guard = (0x043E, struct.pack(">IIeIH6x", 1506, 1506, 3, 455, 923))
        rows = {
            110: (0x03F2, tower),
            110.01: spawn(406, 1506, 17, 11, 94.1, 40),
            110.02: spawn(266, 1500, 14, 11, 80, 0),
            115: level(1500),
            115.01: level(1506),
            115.90: self.shield(222.18213, 1500),
            115.95: self.shot(1, 14),
            116.25: self.shield(60.01997, 1500),
            116.95: self.shot(2),
            117.45: self.hit(186.86722),
            118.65: guard,
            119.10: self.shot(3),
            119.40: self.hit(146.24390),
            120: spawn(406, 1506, 17, 12, 100.01, 40),
            120.01: spawn(266, 1500, 14, 12, 85, 0),
            120.10: self.shot(4),
            120.60: self.hit(146.24390),
        }
        for label, changes in [
            ("full", {}),
            ("expired", {119.3: (0x0446, struct.pack(">II6x", 1506, 455))}),
            ("altered shield", {116.25: self.shield(60.03, 1500)}),
            ("wrong armor", {120.01: spawn(266, 1500, 14, 12, 84, 0)}),
            ("duplicate projectile", {120.10: self.shot(3)}),
            ("short last hit", {120.60: self.hit(146.21)}),
        ]:
            with self.subTest(label=label), TemporaryDirectory() as temp:
                path = Path(temp) / "fight.vgr"
                path.write_bytes(b"".join(frame(t, *msg) for t, msg in sorted((rows | changes).items())))
                result = verify_replay(path)
                self.assertEqual(result["checks"]["turret_damage_ramps_on_heroes"]["pass"], not changes)

    def test_tick_gap_resets_at_launch_not_impact(self):
        # 4.70 seconds between hits, 5.10 seconds between launches.
        rows = {
            327.3: self.shot(4959),
            328.0: self.hit(260),
            332.4: self.shot(5002),
            332.7: self.hit(127.56825),
            333.4: self.shot(5013),
            334.1: self.hit(260),
        }
        self.audit(rows, True)
        self.audit(rows | {332.4: self.shot(4959)}, False)
        self.audit(rows | {332.4: self.shot(5002, 14)}, False)
        rows[332.3] = rows.pop(332.4)
        self.audit(rows, False)

    def test_combined_tower_and_minion_hit_requires_the_observed_raw_damage_and_defenses(self):
        # Rise: a 45 WP shot and the first turret shot both arrive at 1098.10.
        minion = bytearray(120)
        struct.pack_into(">III", minion, 0, 335, 0, 10001)
        minion[116] = 121

        def release(raw):
            return 0x040D, struct.pack(">IIfH3B5x", 10860, 0x005DD10C, raw, 79, 121, 121, 17)

        def checkpoint(armor):
            body = bytearray(hero(397, 1506, 1, 17))
            struct.pack_into(">6f", body, 190, armor, 20, 0, 60.007, 20, 0)
            struct.pack_into(">f", body, 294, 12)
            return 0x03F3, body

        rows = {
            1097: (0x03F2, minion),
            1097.60: release(45),
            1097.80: self.shot(10861),
            1098.05: self.shield(204.50075),
            1098.10: self.shield(18.69176),
            1098.80: self.shot(10865),
            1099: self.hit(269.51221),
            1099.8: self.shot(10870),
            1100: checkpoint(85),
            1100.30: self.hit(373.17075),
            1101.3: self.shot(10879),
            1102: self.hit(373.17075),
        }
        self.audit(rows, True)
        self.audit({t: row for t, row in rows.items() if t != 1097.60}, False)
        self.audit(rows | {1097.60: release(44.9)}, False)
        self.audit(rows | {1100: checkpoint(86)}, False)
        self.audit(rows | {1098.10: self.shield(18.7)}, False)
        self.audit(rows | {1100.30: self.hit(373.15)}, False)
        self.audit(rows | {1099.95: (0x0434, struct.pack(">II6x", 1506, 1))}, False)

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


    def test_last_barrage_projectile_can_find_a_new_target_after_the_channel(self):
        # Solo Rise medium, tick 28660. The last shots have the same
        # origin. Retain the recorded launch ids and the contact bodies.
        ids = [
            0x3785, 0x3786, 0x3789, 0x378b, 0x378d, 0x378f, 0x3791, 0x3795, 0x3796, 0x3798,
            0x379a, 0x379e, 0x37a0, 0x37a2, 0x37a4, 0x37a7, 0x37ab, 0x37ad, 0x37b0, 0x37b2,
            0x37b7, 0x37b8, 0x37b9, 0x37bb, 0x37bd, 0x37be, 0x37c0, 0x37c1, 0x37c2, 0x37c4,
        ]

        def replay(*, omit=None, duplicate=False, extra=False, delay=0, template=265,
                   slot=19, skew=0, moved=False, marker=1506, school=1, instance=0x3f12):
            play = frame(1429.7, 0x0416, bytes.fromhex("000005dd4251f63600000000c0373c48000000000000"))
            shots = bytearray()
            for i, pid in enumerate(ids):
                if i == omit:
                    continue
                body = struct.pack(">I", ids[0] if duplicate and i == 29 else pid) + bytes.fromhex(
                    "259fd523424fa7123d75be29c029d315bf7f89a23d7611febf7f89a23d7611fe00000000006e"
                ) + bytes([slot, slot, 0, 0])
                shots.extend(frame((28594 + 2 * i) / 20 + (skew if i == 5 else 0), 0x040F, body))
                if extra and i == 5:
                    shots.extend(frame(1430.2, 0x040F, body))
            when = 1433 + delay
            return (
                frame(1429, 0x03F3, hero(template, 1501, 1, 19))
                + frame(1429, 0x03F3, hero(397, 1506, 2, 17)) + play + shots
                + frame(when, 0x0415, bytes.fromhex("000005dd000005e20e0000000000"))
                + frame(when, 0x040D, bytes.fromhex("000037c9b1ab298500000000006c1313110000000000"))
                + frame(when, 0x041E, struct.pack(">IIIHB7x", 1506, 1501, 0xc282253f, 10, school))
                + (frame(when, 0x042E, bytes(14)) if moved else b"")
                + frame(when, 0x043E, struct.pack(">IIHIH6x", marker, 1501, 0x3266, instance, 608))
                + frame(when + 0.4, 0x041E, bytes.fromhex("000005e2000005ddc1f5861800050000000000000000"))
            )

        self.check_bonus(replay(), 0)
        for changes in (dict(omit=29), dict(omit=0), dict(omit=4), dict(duplicate=True),
                        dict(extra=True), dict(skew=0.001), dict(delay=0.4), dict(template=266),
                        dict(slot=17), dict(instance=0), dict(marker=1505), dict(school=0), dict(moved=True)):
            with self.subTest(**changes):
                self.check_bonus(replay(**changes), 1)

    def test_forward_barrage_requires_a_matching_earlier_shot_and_impact(self):
        # Same-roster Solo Rise, 444.10s. The barrage crosses the launch
        # tick of a basic attack, which reaches the same hero 150ms later.
        def replay(*, detonation=0xB4D, slot=19, target=1506, ability=0, gap=0.1,
                   native=False, marker_target=1506, duration=0x3266, instance=5170):
            def contact(t, pid, first):
                if native:
                    return frame(t, 0x043E, struct.pack(
                        ">IIHIH6x", 1506 if first else marker_target, 1501,
                        duration, 5169 if first else instance, 608
                    ))
                return frame(t, 0x0410, struct.pack(">I3fB", pid, -7, 0.5, 1.36, 1))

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
                + contact(444.0, 0xB4C, True)
                + frame(444.1, 0x0415, struct.pack(">IIB", 1501, 1506, 13))
                + frame(444.1, 0x040D, struct.pack(">I8xH3B5x", 30370, 108, 19, 19, 17))
                + shot(444.1, 0xB4E)
                + hit(444.1, 1506, -51.42, 10)
                + contact(444.1, detonation, False)
                + hit(444.25, 1506, -69.87, 5)
            )

        self.check_bonus(replay(), 0)
        self.check_bonus(replay(detonation=0xB4E), 1)
        self.check_bonus(replay(slot=17), 1)
        self.check_bonus(replay(target=1500), 1)
        self.check_bonus(replay(ability=1), 1)
        self.check_bonus(replay(gap=0.099), 1)
        self.check_bonus(replay(native=True), 0)
        for change in (dict(marker_target=1505), dict(duration=0x38cc),
                       dict(instance=5169), dict(instance=0), dict(slot=17),
                       dict(ability=1), dict(gap=0.099), dict(target=1500)):
            with self.subTest(change=change):
                self.check_bonus(replay(native=True, **change), 1)



class PacketBoundaryTests(unittest.TestCase):
    def test_persistent_damage_requires_a_live_clock_and_matching_refresh(self):
        def impact(time, word, target=1501):
            return frame(time, 0x041E, struct.pack(">IIfHBB", target, 1500, -12., word, 1, 0))

        def run(*, missing=None, grant=493, target=1501, cancel=0, last=16, end=7.25):
            rows = [
                frame(0., 0x03F3, hero(257, 1500, 1, 16)),
                frame(0., 0x03F3, hero(258, 1501, 2, 17)),
                impact(.75, 10),
                frame(.75, 0x043E, struct.pack(">IIeIH", 1501, 1500, 4., 41, 493)),
                impact(1., 16),
                frame(1.25, 0x0430, struct.pack(">II", 1500, 1501)),
            ]
            for step in range(3, 15):
                if step == 7:
                    rows += [
                        impact(3.25, 10),
                        frame(3.25, 0x043F, struct.pack(">IIeIH", target, 1500, 4., 42, grant)),
                    ]
                if step == 10 and cancel:
                    rows.append(frame(4.75, 0x0445, struct.pack(">II", 1501, cancel)))
                if step != missing:
                    rows.append(impact(step / 2, 16))
            rows.append(impact(end, last))
            return checks(b"".join(rows))["no_dead_hero_actions"]["pass"]

        self.assertTrue(run())
        self.assertTrue(run(cancel=43))
        for change in (dict(missing=6), dict(missing=11), dict(grant=61), dict(target=1502),
                       dict(cancel=42), dict(last=5), dict(end=7.3), dict(end=7.2)):
            with self.subTest(change=change):
                self.assertFalse(run(**change))

    def test_independent_wire_failures(self):
        spawn = bytearray(hero(257, 1500, 1, 16))
        struct.pack_into(">f", spawn, 126, 100.)
        start = frame(0., 0x03F3, spawn)
        end = frame(60., 0xffff, b"")
        stop = frame(1., 0x03fb, struct.pack(">IfffB", 1500, 1., 0., 1., 0))
        death = frame(2., 0x0430, struct.pack(">II", 1500, 1501))
        cast = frame(3., 0x0415, struct.pack(">IIB", 1500, 1501, 1))
        point = frame(3., 0x0416, struct.pack(">I3fB", 1500, 1., 0., 0., 2))
        respawn = frame(4., 0x0432, struct.pack(">I", 1500))
        detonate = frame(3., 0x0410, struct.pack(">I3fB", 42, 1., 0., 0., 1))
        tower = frame(0., 0x03f2, struct.pack(">III105x", 300, 0, 2000))
        shoot = frame(1., 0x0415, struct.pack(">IIB", 2000, 1500, 0))
        malformed = bytearray(spawn)
        struct.pack_into(">I", malformed, 350, 11)
        failures = [
            ("stop_03fb_flag_zero", stop[:-1] + bytes([1])),
            ("stop_03fb_no_same_tick_dup", stop * 2),
            ("no_dead_hero_actions", death + cast + respawn),
            ("no_dead_hero_actions", death + point + respawn),
            ("hero_respawn_0432_paired_with_0430", respawn),
            ("respawn_all_deaths_matched", death),
            ("hero_spawn_embedded_items_valid", frame(1., 0x03f3, malformed)),
            ("detonate_no_multi_pid", detonate * 2),
            ("mana_res2_synced", cast * 2 + point),
            ("hp_res0_no_micro_spam", frame(2., 0x041d, struct.pack(">IfBB", 1500, .1, 0, 0)) * 11),
            ("turret_rotates_via_0415_selectors", tower + shoot),
            ("impact_041e_no_microheal_flood", frame(2., 0x041e, struct.pack(">IIfHBB", 1500, 1500, .5, 5, 0, 0))),
            ("no_child_only_buff_on_hero", frame(1., 0x043e, struct.pack(">IIeIH", 1500, 1500, 2., 8, 712))),
            ("buff_0446_never_sent", frame(2., 0x0446, struct.pack(">II", 1500, 42))),
            ("minion_ms18_no_zero_overwrite", frame(2., 0x041c, struct.pack(">IIfBBB", 2000, 0, 0., 18, 0, 1))),
        ]
        good = checks(start + stop + death + respawn + end)
        for key, bad in failures:
            with self.subTest(key=key):
                self.assertTrue(good[key]["pass"])
                self.assertFalse(checks(start + bad + end)[key]["pass"])


class StatefulInvariantTests(unittest.TestCase):
    ACTOR = 1500
    NO_PARAMETER = 0xFFFFFFFF
    INFINITE = 0xBC00

    def audit(self, *frames, mode=b"*GameMode_Aral_Casual*", height=1.3, strict=False):
        settings = struct.pack(">I28x64s4xB", self.ACTOR, mode, 1)
        with TemporaryDirectory() as directory:
            path = Path(directory) / "synthetic.0.vgr"
            path.write_bytes(b"".join([
                frame(0.0, 0x03E9, bytes(settings)), self.spawn(0.0, height), frame(0.0, 0x0470, b""), *frames,
            ]))
            return verify_replay(path, strict_advisories=strict)["checks"]

    def spawn(self, t, height, barrier=0.0, fortified=0.0, max_barrier=None):
        body = bytearray(hero(257, self.ACTOR, 1, 16))
        struct.pack_into(">fff", body, 18, 1.0, height, 2.0)
        struct.pack_into(">fff", body, 338, barrier, barrier if max_barrier is None else max_barrier, fortified)
        return frame(t, 0x03F3, bytes(body))

    def resource(self, t, value, index=4, mode=0):
        return frame(t, 0x041D, struct.pack(">IfBB4x", self.ACTOR, value, index, mode))

    def grant(self, t, instance, definition=500, bits=INFINITE, actor=ACTOR):
        return frame(t, 0x043E, struct.pack(">IIHIH", actor, actor, bits, instance, definition))

    def cancel(self, t, instance):
        return frame(t, 0x0445, struct.pack(">II", self.ACTOR, instance))

    def death(self, t):
        return frame(t, OP_ACTOR_DEATH, struct.pack(">II", self.ACTOR, 1501))

    def flyout(self, selector, parameter):
        return frame(5.0, 0x0440, struct.pack(">IHI", self.ACTOR, selector, parameter))

    def test_barrier_live_set_mode_1_fails(self):
        name = "barrier_fortified_delta_conservation"
        self.assertFalse(self.audit(self.resource(5.0, 90.0, mode=1))[name]["pass"])
        self.assertTrue(self.audit(self.resource(0.5, 90.0, mode=1))[name]["pass"])
        # Fortified health may be set absolutely.
        self.assertTrue(self.audit(self.resource(5.0, 90.0, index=5, mode=1))[name]["pass"])

    def test_barrier_delta_underflow_fails_and_valid_deltas_pass(self):
        name = "barrier_fortified_delta_conservation"
        hit = frame(6.0, 0x041E, struct.pack(">IIfHBB6x", self.ACTOR, 1501, -30.0, 5, 0, 0))
        # The hit absorbs 30, so only 60 of the 90 points are left to remove.
        self.assertTrue(self.audit(self.resource(5.0, 90.0), hit, self.resource(7.0, -60.0))[name]["pass"])
        self.assertFalse(self.audit(self.resource(5.0, 90.0), hit, self.resource(7.0, -90.0))[name]["pass"])
        self.assertFalse(self.audit(self.resource(5.0, -20.0, index=5))[name]["pass"])

    def test_barrier_before_half_damage_fortification(self):
        name = "barrier_fortified_delta_conservation"
        hit = frame(6.0, 0x041E, struct.pack(">IIfHBB6x", self.ACTOR, 1501, -20.0, 5, 0, 0))
        for barrier, fortified, left, loss in [(0, 40, 30, 10), (8, 40, 34, 6), (8, 3, 0, 9)]:
            with self.subTest(barrier=barrier, fortified=fortified):
                pools = {4: barrier, 5: fortified}
                self.assertEqual(absorb_damage(pools, 20), loss)
                self.assertEqual(pools, {4: 0, 5: left})
                start = self.spawn(5.0, 1.3, barrier, fortified)
                self.assertTrue(self.audit(start, hit, self.resource(7.0, -left, index=5))[name]["pass"])
                self.assertFalse(self.audit(start, hit, self.resource(7.0, -left - 2, index=5))[name]["pass"])

    def test_hero_spawn_fortified_reads_offset_346_not_max_barrier_342(self):
        name = "barrier_fortified_delta_conservation"
        # Offset 338=barrier (0.0), 342=max_barrier (0.0), 346=fortified (61.5).
        checkpoint = self.spawn(10.0, 1.3, barrier=0.0, max_barrier=0.0, fortified=61.5)
        self.assertTrue(self.audit(checkpoint, self.resource(11.0, -61.5, index=5))[name]["pass"])
        self.assertFalse(self.audit(checkpoint, self.resource(11.0, -64.0, index=5))[name]["pass"])

    def test_live_instances_are_global_until_cancel_destroy_or_expiry(self):
        name = "buff_instance_lifecycle_valid"
        first = self.grant(5.0, 7)
        other = self.grant(7.0, 7, actor=1501)
        self.assertFalse(self.audit(first, other)[name]["pass"])
        destroy = frame(6.0, 0x040B, struct.pack(">I", self.ACTOR))
        for end in [self.cancel(6.0, 7), destroy]:
            self.assertTrue(self.audit(first, end, other, strict=True)[name]["pass"])
        short = self.grant(5.0, 7, bits=0x3C00)
        self.assertTrue(self.audit(short, other, strict=True)[name]["pass"])
        extend = frame(5.5, 0x0441, struct.pack(">IIf", self.ACTOR, 7, 10.0))
        self.assertFalse(self.audit(short, extend, other)[name]["pass"])

    def test_explicit_cancel_ends_grant_even_during_opening_grace(self):
        name = "buff_instance_lifecycle_valid"
        ended = self.grant(5.0, 7), self.cancel(6.0, 7)
        for t in (6.0, 20.0):
            self.assertFalse(self.audit(*ended, self.cancel(t, 7), strict=True)[name]["pass"])
        self.assertTrue(self.audit(*ended, self.grant(7.0, 7), self.cancel(8.0, 7), strict=True)[name]["pass"])
        withdraw = self.grant(16.0, 7, definition=25), self.cancel(20.0, 7)
        timeout = frame(20.0, 0x0446, struct.pack(">II", self.ACTOR, 7))
        self.assertTrue(self.audit(*withdraw, timeout, strict=True)[name]["pass"])
        self.assertFalse(self.audit(*withdraw, timeout, timeout, strict=True)[name]["pass"])

    def test_withdraw_timeout_allows_one_same_tick_cancel(self):
        name = "buff_instance_lifecycle_valid"
        grant = self.grant(16.0, 7, definition=25)
        timeout = frame(20.0, 0x0446, struct.pack(">II", self.ACTOR, 7))
        cancel = self.cancel(20.0, 7)
        self.assertTrue(self.audit(grant, timeout, cancel, strict=True)[name]["pass"])
        for tail in [(cancel, cancel), (timeout,), (self.cancel(20.1, 7),)]:
            self.assertFalse(self.audit(grant, timeout, *tail, strict=True)[name]["pass"])
        other = self.grant(16.0, 7, definition=501)
        self.assertFalse(self.audit(other, timeout, cancel, strict=True)[name]["pass"])

    def test_buff_instance_id_out_of_range_and_duplicate_live_fails(self):
        name = "buff_instance_lifecycle_valid"
        self.assertFalse(self.audit(self.grant(5.0, 0))[name]["pass"])
        self.assertFalse(self.audit(self.grant(5.0, 7), self.grant(6.0, 7, definition=501))[name]["pass"])
        self.assertTrue(self.audit(self.grant(5.0, 7), self.cancel(5.5, 7), self.grant(6.0, 7))[name]["pass"])
        # One second in binary16 has expired before the instance is used again.
        self.assertTrue(self.audit(self.grant(5.0, 7, bits=0x3C00), self.grant(7.0, 7, definition=501))[name]["pass"])
        renewed = self.grant(5.0, 7), self.grant(6.0, 7)
        self.assertTrue(self.audit(*renewed)[name]["advisory"])
        self.assertFalse(self.audit(*renewed, strict=True)[name]["pass"])
        # Official IDs are 32-bit counters, so a wide ID alone is valid.
        self.assertIsNone(self.audit(self.grant(5.0, 70_000), strict=True)[name]["advisory"])

    def test_buff_cancel_unknown_instance_fails_and_keyframe_redeclare_passes(self):
        name = "buff_instance_lifecycle_valid"
        self.assertFalse(self.audit(self.cancel(20.0, 9), strict=True)[name]["pass"])
        self.assertTrue(self.audit(self.cancel(5.0, 9), strict=True)[name]["pass"])
        with TemporaryDirectory() as directory:
            for chunk, grant in enumerate((self.grant(5.0, 7), self.grant(10.0, 7))):
                start = 10.0 * chunk
                rows = self.spawn(start, 1.3) + (grant if chunk else b"") + frame(start, 0x0470, b"")
                (Path(directory) / f"match.{chunk}.vgr").write_bytes(rows + (b"" if chunk else grant))
            checks = verify_replay(Path(directory), strict_advisories=True)["checks"]
        self.assertTrue(checks[name]["pass"], checks[name])

    def test_death_releases_only_the_fallen_actors_death_cleared_grants(self):
        name = "buff_instance_lifecycle_valid"
        for death in (self.death(6.0), frame(6.0, OP_ACTOR_DEAD, struct.pack(">I", self.ACTOR))):
            with self.subTest(death=death):
                banner = self.grant(5.0, 7, definition=333)
                for actor in (self.ACTOR, 1501):
                    renewed = self.grant(6.05, 7, definition=333, actor=actor)
                    check = self.audit(banner, death, renewed, mode=b"*GameMode_5v5_SoloBots*", strict=True)[name]
                    self.assertTrue(check["pass"], check)
                for actor, definition in [(self.ACTOR, 61), (1501, 333)]:
                    first = self.grant(5.0, 7, definition=definition, actor=actor)
                    again = self.grant(6.05, 7, definition=definition, actor=actor)
                    check = self.audit(first, death, again, mode=b"*GameMode_5v5_SoloBots*", strict=True)[name]
                    self.assertFalse(check["pass"])
                    self.assertIn("renewed_live=1", check["value"])

    def test_death_allows_same_tick_cancel_but_not_a_later_one(self):
        name = "buff_instance_lifecycle_valid"
        death = self.death(6.0)
        grant = self.grant(5.0, 7, definition=335, bits=0x4900)
        self.assertTrue(self.audit(grant, death, self.cancel(6.0, 7), strict=True)[name]["pass"])
        late = self.audit(grant, death, self.cancel(6.05, 7), strict=True)[name]
        self.assertFalse(late["pass"])
        self.assertIn("orphan_cancels=1", late["value"])

    def test_truncated_actor_death_cannot_release_a_live_instance(self):
        truncated = frame(6.0, OP_ACTOR_DEATH, struct.pack(">I", self.ACTOR))
        check = self.audit(self.grant(5.0, 7, 21), truncated, self.grant(6.05, 7, 21),
                           strict=True)["buff_instance_lifecycle_valid"]
        self.assertFalse(check["pass"])
        self.assertIn("renewed_live=1", check["value"])

    def test_death_clear_ids_match_hero_wire(self):
        import audit_protocol_tables as audit

        tree = audit.Tree(Path(__file__).resolve().parent.parent)
        cleared = audit.parse_cleared_by_death(tree)
        named = {raw: name for name, raw, _ in audit.parse_buff_enum(tree)}
        ids = {raw for raw, name in named.items() if name in cleared}
        # The verifier also knows native definitions the Rust enum does not name.
        self.assertEqual(ids, BUFF_DEFS_CLEARED_BY_DEATH & named.keys())

    def test_same_tick_respawn_grants_survive_pending_death_cleanup(self):
        respawn = frame(6.0, OP_ACTOR_RESPAWN, struct.pack(">Ifff", self.ACTOR, 1., 1.3, 2.))
        for instance in (7, 8):
            with self.subTest(instance=instance):
                # A same-tick cancel also permits reusing the old handle.
                cancel = [self.cancel(6.0, 7)] if instance == 7 else []
                check = self.audit(self.grant(5.0, 7, 21), self.death(6.0), *cancel, respawn,
                                   self.grant(6.0, instance, 21), self.cancel(6.05, instance),
                                   strict=True)["buff_instance_lifecycle_valid"]
                self.assertTrue(check["pass"], check)
                self.assertIn("orphan_cancels=0", check["value"])

    def test_compact_banner_controller_survives_death_until_sale(self):
        banner = frame(5.0, 0x043E, bytes.fromhex("000005dc 000005dc bc00 00001b58 014d"))
        check = self.audit(banner, self.death(6.0), self.cancel(7.0, 7000),
                           strict=True)["buff_instance_lifecycle_valid"]
        self.assertTrue(check["pass"], check)
        self.assertIn("orphan_cancels=0", check["value"])

    def test_travel_controller_crosses_death_but_still_requires_cancel_before_reuse(self):
        # 8454884c #736, #48268, #75391, #82227, #82233. The scene's
        # extended Travel and the compact boot upgrade use actor 1500's 2089.
        scene = frame(5., 0x043F, bytes.fromhex(
            "000005dc 000005dc bc00 00000829 0111 0001 3f800000 00000000 00000000 00000000"
        ))
        compact = bytes.fromhex("000005dc 000005dc bc00 00000829 0111")
        death = frame(6., 0x0430, bytes.fromhex("000005dc 000005df 000000000000"))
        cancel = frame(7., 0x0445, bytes.fromhex("000005dc 00000829 000000000000"))
        upgrade = frame(7., 0x043E, compact)
        name = "buff_instance_lifecycle_valid"
        for grant in (scene, frame(5., 0x043E, compact)):
            with self.subTest(grant=grant):
                check = self.audit(grant, death, cancel, upgrade, strict=True)[name]
                self.assertTrue(check["pass"], check)
                duplicate = self.audit(grant, death, upgrade, strict=True)[name]
                self.assertFalse(duplicate["pass"])
                self.assertIn("renewed_live=1", duplicate["value"])
                extra = self.audit(grant, death, cancel, cancel, strict=True)[name]
                self.assertEqual(extra["orphan_cancels_by_last_definition"], {"273": 1})

    def test_only_the_permanent_aral_self_controller_survives_death(self):
        name = "buff_instance_lifecycle_valid"
        # Other post-death references include #48000 in 8454884c (Lifespring)
        # and #19284..86 in b98d3255 (three vamp controllers).
        for definition in (258, 273, 296, 300, 305, 307, 325, 326, 327, 329, 337):
            with self.subTest(definition=definition):
                self.assertIn(definition, BUFF_DEFS_CLEARED_BY_DEATH)
                controller = self.grant(5., 7000, definition)
                end = self.death(6.), self.cancel(7., 7000)
                good = self.audit(controller, *end, strict=True)[name]
                self.assertTrue(good["pass"], good)
                finite = self.grant(5., 7000, definition, bits=0x4900)
                foreign = frame(5., 0x043E, struct.pack(">IIHIH", self.ACTOR, 1501, self.INFINITE, 7000, definition))
                for grant in (finite, foreign):
                    bad = self.audit(grant, *end, strict=True)[name]
                    self.assertEqual(bad["orphan_cancels_by_last_definition"], {str(definition): 1})
                rise = self.audit(controller, *end, mode=b"*GameMode_5v5_SoloBots*", strict=True)[name]
                self.assertFalse(rise["pass"])
                sim = self.grant(5., 7, definition)
                both = self.audit(controller, sim, *end, self.cancel(7., 7), strict=True)[name]
                self.assertEqual(both["orphan_cancels_by_last_definition"], {str(definition): 1})

    def test_headerless_checkpoint_distinguishes_compact_and_extended_banner(self):
        prefix = struct.pack(">IIHIH", self.ACTOR, self.ACTOR, self.INFINITE, 7000, 333)
        compact = frame(5.0, 0x043E, prefix)
        extended = frame(5.0, 0x043F, prefix + struct.pack(">H16x", 1))
        for grant, orphans in [(compact, 0), (extended, 1)]:
            raw = grant + self.death(6.0) + self.cancel(7.0, 7000)
            check = buff_lifecycle_check([(0, *row) for row in vgr_records(raw)])
            self.assertIn(f"orphan_cancels={orphans}", check["value"])

    def test_headerless_travel_requires_aral_scene_speed_word(self):
        prefix = bytes.fromhex("000005dc 000005dc bc00 00000829 0111")
        for speed, orphans in [(1., 0), (0., 1)]:
            scene = frame(5., 0x043F, prefix + struct.pack(">Hf12x", 1, speed))
            raw = scene + self.death(6.) + self.cancel(7., 2089)
            check = buff_lifecycle_check([(0, *row) for row in vgr_records(raw)])
            self.assertIn(f"orphan_cancels={orphans}", check["value"])

    def test_death_preserves_inventory_controllers_with_shared_definitions(self):
        name = "buff_instance_lifecycle_valid"
        death = self.death(6.0)
        # Sprint Boots, Stormguard Banner and Stormcrown each own one controller.
        for definition, handle in [(274, 7000), (333, 7001), (335, 7002)]:
            with self.subTest(definition=definition):
                controller = self.grant(5.0, handle, definition)
                sim = self.grant(5.0, 7, definition)
                check = self.audit(controller, sim, death, self.grant(6.05, 7, definition),
                                   self.cancel(6.05, handle), strict=True)[name]
                self.assertTrue(check["pass"], check)

    def test_destroy_discards_pending_death_before_actor_reuse(self):
        death = frame(6.0, OP_ACTOR_DEAD, struct.pack(">I", self.ACTOR))
        destroy = frame(6.0, OP_DESTROY_ENTITY, struct.pack(">I", self.ACTOR))
        check = self.audit(self.grant(5.0, 7, 21), death, destroy, self.grant(6.0, 7, 21),
                           self.cancel(6.05, 7), strict=True)["buff_instance_lifecycle_valid"]
        self.assertTrue(check["pass"], check)

    def test_terrain_elevation_collapse_fails_on_aral_and_ignores_flat_blitz(self):
        name = "terrain_elevation_preserved"
        dash = frame(5.0, 0x0403, struct.pack(">IffffH", self.ACTOR, 9.0, 4.0, 0.0, 5.0, 0))
        teleport = [frame(6.0, 0x0409, struct.pack(">IfffB", self.ACTOR, 4.0, 0.0, 5.0, flag)) for flag in (0, 1)]
        self.assertFalse(self.audit(dash)[name]["pass"])
        self.assertFalse(self.audit(teleport[0])[name]["pass"])
        self.assertFalse(self.audit(self.spawn(5.0, 0.0), mode=b"*GameMode_5v5_SoloBots*")[name]["pass"])
        # Official respawn approaches have flag 1 and y=0.
        self.assertTrue(self.audit(teleport[1])[name]["pass"])
        self.assertTrue(self.audit(dash, teleport[0], mode=b"*GameMode_Blitz_3v3*", height=0.0)[name]["pass"])

    def test_zero_height_stop_fails_without_a_later_declaration(self):
        name = "terrain_elevation_preserved"
        stop = frame(5.0, 0x03FB, struct.pack(">IfffB", self.ACTOR, 1.0, 0.0, 2.0, 0))
        self.assertFalse(self.audit(stop)[name]["pass"])
        self.assertFalse(self.audit(stop, mode=b"*GameMode_5v5_SoloBots*")[name]["pass"])
        self.assertTrue(self.audit(stop, mode=b"*GameMode_Blitz_3v3*")[name]["pass"])

    def test_declaration_with_the_elevation_before_the_last_stop_is_reported(self):
        name = "terrain_elevation_preserved"
        stop = frame(5.0, 0x03FB, struct.pack(">IfffB", self.ACTOR, 1.0, 0.037, 2.0, 0))
        self.assertTrue(self.audit(stop, self.spawn(6.0, 1.297))[name]["advisory"])
        self.assertIsNone(self.audit(stop, self.spawn(6.0, 0.037))[name]["advisory"])

    def test_flyout_widths_match_captured_blocked_status(self):
        name = "flyout_0440_status_parameter_valid"
        # lyra_bulwark.tsv, actor 1501 at 73697 ms, with four padding bytes.
        body = bytes.fromhex("000005dd0007ffffffff00000000")
        for size in (0, 6, 9, 10, 11, 12, 13, 14, 15, 18):
            with self.subTest(size=size):
                result = self.audit(frame(5.0, 0x0440, (body + bytes(4))[:size]))[name]
                self.assertEqual(result["pass"], size in (10, 14))
                self.assertIn("1 flyouts", result["value"])

    def test_flyout_0440_status_requires_0xffffffff_parameter(self):
        name = "flyout_0440_status_parameter_valid"
        for selector in (0, 7, 19):
            self.assertTrue(self.audit(self.flyout(selector, self.NO_PARAMETER))[name]["pass"])
            self.assertFalse(self.audit(self.flyout(selector, 0))[name]["pass"])

    def test_flyout_0440_score_and_gameover_allow_numeric_parameter(self):
        frames = [self.flyout(selector, 3) for selector in range(20, 25)]
        self.assertTrue(self.audit(*frames)["flyout_0440_status_parameter_valid"]["pass"])

    def test_flyout_0440_invalid_selector_fails(self):
        check = self.audit(self.flyout(25, self.NO_PARAMETER))["flyout_0440_status_parameter_valid"]
        self.assertFalse(check["pass"])


    def test_kestrel_adrenaline_665_counts_as_stack_refresh_buff(self):
        raw = frame(0.0, 0x03F3, hero(279, 1500, 1, 17))
        raw += frame(0.0, 0x03F3, hero(267, 1504, 1, 21))
        raw += frame(1.0, 0x043E, struct.pack(">IIeIH6x", 1504, 1504, 6.0, 7329, 665))
        for i in range(25):
            raw += frame(2.0 + i * 2.0, 0x0441, struct.pack(">IIe4x", 1504, 7329, 6.0))
        raw += frame(60.0, 0x0470, b"\0")
        check = replay_chunks(raw)["checks"]["buff_0441_no_flood"]
        self.assertTrue(check["pass"], check)
        self.assertTrue(check["value"].startswith("0 non-stack"))

    def test_permanent_boot_controllers_use_max_bucket0_outside_stat18(self):
        def walk(*, defs, cancel_all=False, speed=4.2):
            lyra = bytearray(hero(269, 1502, 1, 17))
            struct.pack_into(">fff", lyra, 18, 0.0, 0.0, 0.0)
            struct.pack_into(">f", lyra, 74, 3.7)
            raw = frame(0.0, 0x03F3, lyra)
            for idx, bdef in enumerate(defs, start=1):
                raw += frame(
                    35.0,
                    0x043E,
                    struct.pack(">IIeIH6x", 1502, 1502, -0.01, 7000 + idx, bdef),
                )
            if cancel_all:
                for idx in range(1, len(defs) + 1):
                    raw += frame(36.0, 0x0445, struct.pack(">II6x", 1502, 7000 + idx))
            raw += frame(40.0, 0x042E, struct.pack(">Iff2x", 1502, 0.0, 0.0))
            raw += frame(41.0, 0x03FB, struct.pack(">IfffB5x", 1502, speed, 0.0, 0.0, 0))
            raw += frame(45.0, 0x0470, b"\0")
            return replay_chunks(raw)["metrics"]["movement"]

        # Halcyon Chargers grants both 275 (+0.3) and 277 (+0.5); bucket 0 takes MAX = +0.5
        # (3.7 + 0.5 = 4.2, +13.5% over StatBlock[18] alone) without summing to +0.8 (4.5).
        ok = walk(defs=(275, 277), speed=4.2)
        self.assertEqual(ok["walk_segments_evaluated"], 1)
        self.assertEqual(ok["walk_segments_over_10pct_fast"], 0)
        # Summing 0.3 + 0.5 would falsely permit 4.9 (> +10% above 4.2); MAX rejects it.
        too_fast = walk(defs=(275, 277), speed=4.9)
        self.assertEqual(too_fast["walk_segments_over_10pct_fast"], 1)
        # Cancelling the boot controllers drops bucket 0 back to 0.0 so 4.2 exceeds +10%.
        cancelled = walk(defs=(275, 277), cancel_all=True, speed=4.2)
        self.assertEqual(cancelled["walk_segments_over_10pct_fast"], 1)
        # SprintBoots (274 = +0.3) allows 4.0 but rejects 4.5.
        self.assertEqual(walk(defs=(274,), speed=4.0)["walk_segments_over_10pct_fast"], 0)
        self.assertEqual(walk(defs=(274,), speed=4.5)["walk_segments_over_10pct_fast"], 1)

    def test_bucket0_boots_drive_dead_reckoning_rise_death_clear_and_homeguard(self):
        # 1. Dead-reckoning (`hero_042e_err1`) includes active bucket-0 speed (+0.5 from 276)
        #    without false >1u drift over a 2.5s walk.
        lyra = bytearray(hero(269, 1502, 1, 17))
        struct.pack_into(">fff", lyra, 18, 0.0, 0.0, 0.0)
        struct.pack_into(">f", lyra, 74, 3.7)
        raw = frame(0.0, 0x03F3, lyra)
        raw += frame(35.0, 0x043E, struct.pack(">IIeIH6x", 1502, 1502, -0.01, 7101, 276))
        raw += frame(40.0, 0x042E, struct.pack(">Iff2x", 1502, 0.0, 0.0))
        raw += frame(40.0, 0x03F8, struct.pack(">Bff5x", 17, 20.0, 0.0))
        # After 2.5s at 3.7 + 0.5 = 4.2 u/s, hero reaches x = 10.5u (without bucket 0: 9.25u -> err 1.25u > 1u).
        raw += frame(42.5, 0x042E, struct.pack(">Iff2x", 1502, 10.5, 0.0))
        raw += frame(45.0, 0x0470, b"\0")
        dr = replay_chunks(raw)["checks"]["hero_no_oscillation_or_large_042e_drift"]
        self.assertTrue(dr["pass"], dr)
        self.assertIn("042e_err>1u_max=0.0/m", dr["value"])

        # 2. Rise death clears BUFF 274 (f2c=0), so a hero that dies and sells SprintBoots
        #    before respawn cannot falsely claim +0.3 bucket-0 speed after respawning.
        mode = b"*GameMode_5v5_SoloBots*".ljust(69, b"\0")
        rise_raw = frame(0.0, 0x046F, mode) + frame(0.0, 0x03F3, lyra)
        rise_raw += frame(35.0, 0x043E, struct.pack(">IIeIH6x", 1502, 1502, -1.0, 7102, 274))
        rise_raw += frame(36.0, 0x0430, struct.pack(">II6x", 1502, 1502))
        rise_raw += frame(38.0, 0x0432, struct.pack(">Ifff6x", 1502, 0.0, 0.0, 0.0))
        rise_raw += frame(60.0, 0x042E, struct.pack(">Iff2x", 1502, 0.0, 0.0))
        rise_raw += frame(61.0, 0x03FB, struct.pack(">IfffB5x", 1502, 4.2, 0.0, 0.0, 0))
        rise_raw += frame(65.0, 0x0470, b"\0")
        self.assertEqual(
            replay_chunks(rise_raw)["metrics"]["movement"]["walk_segments_over_10pct_fast"],
            1,
        )

        # 3. Rise homeguard departure after buying SprintBoots (BUFF 274, 0 0x041C[18]) uses
        #    walk_speed = base (3.9) + bucket 0 (0.3) + homeguard (2.05) = 6.25 u/s; buying
        #    274 at or after launch is rejected.
        def rise_sprint_homeguard(buy_at):
            pt, launch, end = 790.0, 788.55, 798.45
            spawn = bytearray(hero(397, 1505, 2, 21))
            struct.pack_into(">f", spawn, 74, 3.9)
            goal = bytes.fromhex("1542619f1441afbeec")
            first = frame(pt - 10, 0x03F3, hero(925, 1500, 1, 14))
            first += frame(pt - 10, 0x03F3, spawn)
            events = [
                (782.15, 0x043E, bytes.fromhex("000005e1000005e144000031000c0019000000000000")),
                (786.10, 0x0446, bytes.fromhex("000005e10031000c000000000000")),
                (786.10, 0x0409, bytes.fromhex("000005e142ca00003d75c28fc0400000000000000000")),
                (786.10, 0x041E, bytes.fromhex("000005e1000005e14413600000050000000000000000")),
                (786.10, 0x0445, bytes.fromhex("000005e10031000c000000000000")),
                (buy_at, 0x043E, struct.pack(">IIeIH6x", 1505, 1505, -1.0, 7105, 274)),
                (launch, 0x03F8, goal + bytes(5)),
            ]
            for when, op, data in sorted(events, key=lambda entry: entry[0]):
                first += frame(when, op, data)
            spawn[18:30] = bytes.fromhex("42ba2f703d75c28f3fb6b261")
            second = frame(pt, 0x03F3, spawn)
            second += frame(pt, 0x043E, struct.pack(">IIeIH6x", 1505, 1505, -1.0, 7105, 274))
            second += frame(pt, 0x03F8, goal)
            second += frame(end, 0x03F8, bytes.fromhex("1542426be141afbeec0000000000"))
            second += frame(end, 0x042E, bytes.fromhex("000005e1425f19fd41b0adb00000"))
            return checkpoint_metrics(first, second)["corr_042e_gt5u_jumps"]

        self.assertEqual(rise_sprint_homeguard(786.45), 0)
        self.assertEqual(rise_sprint_homeguard(788.55), 1)
        self.assertEqual(rise_sprint_homeguard(788.60), 1)


if __name__ == "__main__":
    unittest.main()
