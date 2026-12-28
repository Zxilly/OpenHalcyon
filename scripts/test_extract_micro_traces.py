"""Tests for the micro-trace extractor, using synthetic captures only."""

import contextlib
import io
import json
import struct
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

import extract_micro_traces as traces

ACTOR = 0x5DC
OTHER = 0x5E1


def packet(opcode: int, actor: int, body: bytes) -> bytes:
    return struct.pack(">HI", opcode, actor) + body


def gold(actor: int, amount: float) -> bytes:
    return packet(traces.MODIFY_RESOURCE, actor, struct.pack(">fB", amount, traces.GOLD))


def level_up(actor: int, delta: int) -> bytes:
    return packet(traces.LEVEL_UP, actor, struct.pack(">I", delta))


def buff(actor: int, definition: int, instance: int = 0) -> bytes:
    return packet(traces.APPLY_BUFF_COMPACT, actor, bytes(6) + struct.pack(">IH", instance, definition))


def removal(opcode: int, actor: int, instance: int) -> bytes:
    return packet(opcode, actor, struct.pack(">I", instance))


def impact(actor: int, source: int) -> bytes:
    return packet(traces.HEALTH_IMPACT, actor, struct.pack(">If", source, -10.0))


class ExtractMicroTracesTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        opcodes = self.root / traces.OPCODES
        opcodes.parent.mkdir(parents=True)
        opcodes.write_bytes((traces.ROOT / traces.OPCODES).read_bytes())
        self.names = traces.opcode_names(self.root)
        self.capture = self.root / "synthetic.jsonl"

    def write(self, records):
        self.capture.write_text("".join(json.dumps(record) + "\n" for record in records), encoding="utf-8")

    def spec(self, **changes):
        values = {
            "id": "synthetic",
            "capture": self.capture.name,
            "rows": (1, 2),
            "actor": ACTOR,
            "opcodes": (traces.MODIFY_RESOURCE, traces.LEVEL_UP),
            "buffs": None,
            "forbidden": (),
        }
        values.update(changes)
        return traces.SLICES[0]._replace(**values)

    def canonical(self, name, **changes):
        spec = next(s for s in traces.SLICES if s.id == name)
        return spec._replace(actor=ACTOR, **changes)

    def run_main(self, spec, *arguments):
        output, errors = io.StringIO(), io.StringIO()
        with mock.patch.object(traces, "SLICES", (spec,)):
            with contextlib.redirect_stdout(output), contextlib.redirect_stderr(errors):
                code = traces.main([str(self.capture), "--repo-root", str(self.root), *arguments])
        return code, output.getvalue(), errors.getvalue()

    def test_upgrade_requires_live_handles_and_exact_cancel_regrant_pairs(self):
        spec = self.canonical("aral_8454_ardan_treads_81941", rows=(2, 5))
        self.assertIn(traces.CANCEL_BUFF, spec.opcodes)
        first, second = buff(ACTOR, 275, 8475), buff(ACTOR, 273, 2089)
        cancel = removal(traces.CANCEL_BUFF, ACTOR, 8475)
        other = removal(traces.CANCEL_BUFF, ACTOR, 2089)

        def verify(packets):
            self.write({"dir": "S->C", "dec": p.hex()} for p in packets)
            traces.verify_controller_reuse(self.capture, spec)

        verify([first, second, cancel, other, first, second])
        for packets in (
            [first, first, cancel, other, first, second],
            [first, second, cancel, cancel, first, second],
            [first, second, cancel, first, other, second],
            [first, second, cancel, other, first, buff(ACTOR, 273, 9999)],
            [first, second, cancel, other, second, first],
        ):
            with self.subTest(packets=packets), self.assertRaises(traces.CaptureError):
                verify(packets)

    def test_both_capture_layouts_give_the_same_sequence(self):
        packets = [gold(ACTOR, 1.0), gold(ACTOR, -300.0), level_up(ACTOR, 1)]
        sequences = []
        for key in ("payload", "dec"):
            self.write({"dir": "S->C", key: data.hex(" ")} for data in packets)
            sequences.append(traces.expected_sequence(self.capture, self.spec(), self.names))
        self.assertEqual(sequences[0], sequences[1])
        self.assertEqual(
            [entry["matcher"] for entry in sequences[0]],
            [
                {"kind": "resource", "resource": traces.GOLD, "sign": -1, "exact_delta": -300.0},
                {"kind": "level_delta", "delta": 1},
            ],
        )

    def test_other_actors_client_packets_and_unlisted_buffs_are_skipped(self):
        self.write(
            [
                {"dir": "S->C", "payload": gold(OTHER, 5.0).hex()},
                {"dir": "C->S", "payload": gold(ACTOR, 5.0).hex()},
                {"dir": "S->C", "payload": buff(ACTOR, 7).hex()},
                {"dir": "S->C", "payload": buff(ACTOR, 259).hex()},
            ]
        )
        spec = self.spec(rows=(0, 3), opcodes=(traces.APPLY_BUFF_COMPACT,), buffs=(259,))
        sequence = traces.expected_sequence(self.capture, spec, self.names)
        self.assertEqual([entry["matcher"] for entry in sequence], [{"kind": "buff", "definition": 259}])

    def test_removed_buffs_are_named_by_grants_before_the_slice(self):
        instance = 15458
        self.write(
            {"dir": "S->C", "payload": data.hex()}
            for data in [
                buff(ACTOR, 25, instance),
                buff(OTHER, 7, instance),
                removal(traces.TIMEOUT_BUFF, ACTOR, instance),
                removal(traces.CANCEL_BUFF, ACTOR, instance),
            ]
        )
        spec = self.spec(rows=(2, 3), opcodes=(traces.TIMEOUT_BUFF, traces.CANCEL_BUFF))
        sequence = traces.expected_sequence(self.capture, spec, self.names)
        self.assertEqual([entry["matcher"] for entry in sequence], [{"kind": "buff", "definition": 25}] * 2)

    def test_removing_an_ungranted_buff_is_an_error(self):
        self.write([{"dir": "S->C", "payload": removal(traces.CANCEL_BUFF, ACTOR, 9).hex()}])
        spec = self.spec(rows=(0, 0), opcodes=(traces.CANCEL_BUFF,))
        with self.assertRaisesRegex(traces.CaptureError, "instance 9"):
            traces.expected_sequence(self.capture, spec, self.names)

    def test_target_slices_keep_the_projectile_and_only_the_subjects_impact(self):
        projectile, bystander = 0x122A, 0x5DD
        self.write(
            {"dir": "S->C", "payload": data.hex()}
            for data in [
                packet(traces.FIRE_PROJECTILE, projectile, bytes(16)),
                impact(OTHER, bystander),
                impact(bystander, ACTOR),
                impact(OTHER, ACTOR),
            ]
        )
        spec = self.spec(rows=(0, 3), opcodes=(traces.FIRE_PROJECTILE, traces.HEALTH_IMPACT), target=OTHER)
        sequence = traces.expected_sequence(self.capture, spec, self.names)
        self.assertEqual(
            [(entry["opcode"], entry["actor"]) for entry in sequence],
            [(self.names[traces.FIRE_PROJECTILE], "any"), (self.names[traces.HEALTH_IMPACT], "target")],
        )
        with self.assertRaisesRegex(traces.CaptureError, "0x040D"):
            traces.expected_sequence(self.capture, spec._replace(target=None), self.names)

    def test_a_second_target_and_target_opcodes_have_their_own_roles(self):
        second, bystander = 0x5E2, 0x5DD
        self.write(
            {"dir": "S->C", "payload": data.hex()}
            for data in [
                impact(second, ACTOR),
                buff(second, 749),
                buff(bystander, 749),
                impact(OTHER, ACTOR),
                buff(OTHER, 749),
            ]
        )
        spec = self.spec(
            rows=(0, 4), opcodes=(traces.HEALTH_IMPACT, traces.APPLY_BUFF_COMPACT), buffs=frozenset({749}),
            target=OTHER, second_target=second, target_opcodes=(traces.APPLY_BUFF_COMPACT,),
        )
        sequence = traces.expected_sequence(self.capture, spec, self.names)
        self.assertEqual([entry["actor"] for entry in sequence], ["target2", "target2", "target", "target"])

    def test_resource_filter_keeps_only_the_listed_pairs(self):
        stamina = packet(traces.MODIFY_RESOURCE, ACTOR, struct.pack(">fB", -45.0, traces.STAMINA))
        self.write({"dir": "S->C", "payload": data.hex()} for data in [gold(ACTOR, 1.0), stamina])
        spec = self.spec(
            rows=(0, 1), opcodes=(traces.MODIFY_RESOURCE,), resources=frozenset({(traces.STAMINA, -1)}),
        )
        sequence = traces.expected_sequence(self.capture, spec, self.names)
        self.assertEqual([entry["matcher"]["resource"] for entry in sequence], [traces.STAMINA])

    def test_visibility_and_override_values_are_read_from_the_body(self):
        # The offsets count from the actor id, which `packet` writes itself.
        actor_size = struct.calcsize(">I")
        shown = bytes(traces.VISIBILITY_STATE_OFFSET - actor_size) + bytes([1, 0])
        override = bytes(traces.OVERRIDE_SELECTOR_OFFSET - actor_size) + struct.pack(">II", 10, 1)
        self.write(
            {"dir": "S->C", "payload": data.hex()}
            for data in [
                packet(traces.MODIFY_VISIBILITY, ACTOR, shown),
                packet(traces.OVERRIDE_ABILITY, ACTOR, override),
            ]
        )
        spec = self.spec(rows=(0, 1), opcodes=(traces.MODIFY_VISIBILITY, traces.OVERRIDE_ABILITY))
        sequence = traces.expected_sequence(self.capture, spec, self.names)
        self.assertEqual(
            [entry["matcher"] for entry in sequence],
            [{"kind": "visibility", "state": 1}, {"kind": "override", "selector": 10, "ability": 1}],
        )

    def test_missing_opcode_and_short_capture_are_errors(self):
        self.write({"dir": "S->C", "payload": gold(ACTOR, 1.0).hex()} for _ in range(3))
        with self.assertRaisesRegex(traces.CaptureError, "0x0434"):
            traces.expected_sequence(self.capture, self.spec(), self.names)
        with self.assertRaisesRegex(traces.CaptureError, "ends before row 9"):
            traces.expected_sequence(self.capture, self.spec(rows=(1, 9)), self.names)
        code, _, errors = self.run_main(self.spec())
        self.assertEqual(code, 2)
        self.assertIn("0x0434", errors)

    def test_write_then_verify_and_detect_a_stale_fixture(self):
        self.write({"dir": "S->C", "payload": data.hex()} for data in [gold(ACTOR, 1.0)] * 2 + [level_up(ACTOR, 1)])
        self.assertEqual(self.run_main(self.spec())[0], 1)
        self.assertEqual(self.run_main(self.spec(), "--write")[0], 0)
        self.assertEqual(self.run_main(self.spec())[:2], (0, "ok synthetic.json\n"))
        fixture = self.root / traces.FIXTURES / "synthetic.json"
        fixture.write_text(fixture.read_text(encoding="utf-8") + "\n", encoding="utf-8")
        self.assertEqual(self.run_main(self.spec())[:2], (1, "STALE synthetic.json\n"))

    def test_ability_grant_allies_next_target_and_self_impact_sources(self):
        ally, ally2, tower, inner = 0x5DD, 0x5DF, 0x7DF, 0x7DE
        self.write(
            {"dir": "S->C", "payload": data.hex()}
            for data in [
                packet(traces.GRANT_ABILITY, ACTOR, struct.pack(">I", 2)),
                packet(traces.FIRE_POINT_PROJECTILE, 0x26DC, bytes(16)),
                impact(ACTOR, OTHER),
                impact(ACTOR, tower),
                gold(ally2, 300.0),
                gold(ally, 300.0),
                packet(traces.DECREMENT_BUFF_STACK, inner, bytes(8)),
            ]
        )
        spec = self.spec(
            rows=(0, 6),
            opcodes=(
                traces.GRANT_ABILITY,
                traces.FIRE_POINT_PROJECTILE,
                traces.HEALTH_IMPACT,
                traces.MODIFY_RESOURCE,
                traces.DECREMENT_BUFF_STACK,
            ),
            target=tower,
            ally=ally,
            second_ally=ally2,
            ally_opcodes=(traces.MODIFY_RESOURCE,),
            next_target=inner,
            next_target_opcodes=(traces.DECREMENT_BUFF_STACK,),
            self_impact_sources=frozenset({tower}),
        )
        sequence = traces.expected_sequence(self.capture, spec, self.names)
        self.assertEqual(
            [(entry["opcode"], entry["actor"], entry["matcher"]) for entry in sequence],
            [
                (self.names[traces.GRANT_ABILITY], "subject", {"kind": "ability_grant", "slot": 2}),
                (self.names[traces.FIRE_POINT_PROJECTILE], "any", {"kind": "any"}),
                (self.names[traces.HEALTH_IMPACT], "subject", {"kind": "any"}),
                (
                    self.names[traces.MODIFY_RESOURCE],
                    "ally2",
                    {"kind": "resource", "resource": traces.GOLD, "sign": 1, "exact_delta": 300.0},
                ),
                (
                    self.names[traces.MODIFY_RESOURCE],
                    "ally",
                    {"kind": "resource", "resource": traces.GOLD, "sign": 1, "exact_delta": 300.0},
                ),
                (self.names[traces.DECREMENT_BUFF_STACK], "next_target", {"kind": "any"}),
            ],
        )

    def test_cooldown_and_buff_stack_matchers_are_decoded(self):
        cooldown = packet(traces.MODIFY_COOLDOWN, ACTOR, struct.pack(">IfB", 0x332DE7E0, 0.0, 0))
        stack = packet(traces.MODIFY_BUFF_STACK, ACTOR, struct.pack(">II", 8578, 7))
        self.write({"dir": "S->C", "payload": data.hex()} for data in [cooldown, stack])
        spec = self.spec(
            rows=(0, 1),
            opcodes=(traces.MODIFY_COOLDOWN, traces.MODIFY_BUFF_STACK),
        )
        sequence = traces.expected_sequence(self.capture, spec, self.names)
        self.assertEqual(
            [entry["matcher"] for entry in sequence],
            [
                {"kind": "cooldown", "key": 0x332DE7E0, "value": 0.0, "mode": 0},
                {"kind": "buff_stack", "count": 7},
            ],
        )

    def test_orbit_zone_and_directed_detonate_matching(self):
        child, zone, proj, stray_proj = 0x12CF, 0x12D4, 0x183E, 0x181E
        orbit_start = packet(
            traces.AUTO_ORBIT,
            child,
            struct.pack(">IIIIfff", 0, 0, ACTOR, 0x3E3270A0, 1.0, 0.0, 2.0),
        )
        zone_create = packet(
            traces.CREATE_ZONE_OF_CONTROL,
            zone,
            struct.pack(">IIfffB", ACTOR, child, 5.5, -1.0, 0.0, 1),
        )
        orbit_cancel = packet(traces.CANCEL_AUTO_ORBIT, child, struct.pack(">fff", 1.0, 0.0, 2.0))
        zone_destroy = packet(traces.DESTROY_ZONE_OF_CONTROL, zone, bytes(2))
        directed = packet(traces.FIRE_DIRECTED_PROJECTILE, proj, bytes(24))
        stray_detonate = packet(traces.DETONATE_PROJECTILE, stray_proj, bytes(18))
        matched_detonate = packet(traces.DETONATE_PROJECTILE, proj, bytes(18))
        self.write(
            {"dir": "S->C", "payload": data.hex()}
            for data in [
                orbit_start,
                zone_create,
                orbit_cancel,
                zone_destroy,
                directed,
                stray_detonate,
                matched_detonate,
            ]
        )
        spec = self.spec(
            rows=(0, 6),
            opcodes=(
                traces.AUTO_ORBIT,
                traces.CREATE_ZONE_OF_CONTROL,
                traces.CANCEL_AUTO_ORBIT,
                traces.DESTROY_ZONE_OF_CONTROL,
                traces.FIRE_DIRECTED_PROJECTILE,
                traces.DETONATE_PROJECTILE,
            ),
            target=OTHER,
            forbidden=((traces.ACTOR_DEATH, None),),
        )
        built = traces.build(self.capture, spec, self.names)
        self.assertEqual(
            [(entry["opcode"], entry["actor"], entry["matcher"]) for entry in built["expected_sequence"]],
            [
                (self.names[traces.AUTO_ORBIT], "any", {"kind": "any"}),
                (self.names[traces.CREATE_ZONE_OF_CONTROL], "any", {"kind": "zone", "radius": 5.5, "flag": 1}),
                (self.names[traces.CANCEL_AUTO_ORBIT], "any", {"kind": "any"}),
                (self.names[traces.DESTROY_ZONE_OF_CONTROL], "any", {"kind": "any"}),
                (self.names[traces.FIRE_DIRECTED_PROJECTILE], "any", {"kind": "any"}),
                (self.names[traces.DETONATE_PROJECTILE], "any", {"kind": "any"}),
            ],
        )
        self.assertEqual(
            built["forbidden_opcodes"],
            [{"opcode": self.names[traces.ACTOR_DEATH], "definition": None}],
        )

    def test_entity_spawn_and_auto_actor_bounce_matchers_are_decoded(self):
        mine = packet(traces.ENTITY_SPAWN, 437, bytes(42))
        bounce = packet(traces.AUTO_ACTOR_BOUNCE, OTHER, struct.pack(">ffI", 6.0, 5.0, 1))
        point_proj = packet(traces.FIRE_POINT_PROJECTILE, 0x114C, bytes(16))
        detonate = packet(traces.DETONATE_PROJECTILE, 0x114C, bytes(18))
        self.write(
            {"dir": "S->C", "payload": data.hex()}
            for data in [mine, bounce, point_proj, detonate]
        )
        spec = self.spec(
            rows=(0, 3),
            opcodes=(
                traces.ENTITY_SPAWN,
                traces.AUTO_ACTOR_BOUNCE,
                traces.FIRE_POINT_PROJECTILE,
                traces.DETONATE_PROJECTILE,
            ),
            target=OTHER,
            target_opcodes=(traces.AUTO_ACTOR_BOUNCE,),
        )
        sequence = traces.expected_sequence(self.capture, spec, self.names)
        self.assertEqual(
            [(entry["opcode"], entry["actor"], entry["matcher"]) for entry in sequence],
            [
                (self.names[traces.ENTITY_SPAWN], "any", {"kind": "entity_spawn", "template": 437}),
                (
                    self.names[traces.AUTO_ACTOR_BOUNCE],
                    "target",
                    {"kind": "bounce", "height": 6.0, "duration": 5.0, "enabled": 1},
                ),
                (self.names[traces.FIRE_POINT_PROJECTILE], "any", {"kind": "any"}),
                (self.names[traces.DETONATE_PROJECTILE], "any", {"kind": "any"}),
            ],
        )

    def test_projectile_operand_filter_keeps_matching_shots_only(self):
        other_shot = packet(traces.FIRE_PROJECTILE, 0x1BD2, struct.pack(">IfH3B", 0x1813FA9A, 0.0, 112, 5, 5, 17))
        hellfire = packet(traces.FIRE_PROJECTILE, 0x1BFF, struct.pack(">IfH3B", 0x79E63356, 0.0, 94, 21, 21, 20))
        self.write({"dir": "S->C", "payload": data.hex()} for data in [other_shot, hellfire])
        spec = self.spec(
            rows=(0, 1),
            opcodes=(traces.FIRE_PROJECTILE,),
            target=OTHER,
            projectile_operands=frozenset({94}),
        )
        sequence = traces.expected_sequence(self.capture, spec, self.names)
        self.assertEqual(
            [(entry["opcode"], entry["actor"], entry["matcher"]) for entry in sequence],
            [(self.names[traces.FIRE_PROJECTILE], "any", {"kind": "projectile", "operand": 94})],
        )

    def test_point_item_activation_keeps_fire_point_projectile_without_target(self):
        activated = packet(traces.ITEM_ACTIVATED, ACTOR, bytes(21))
        flare = packet(traces.FIRE_POINT_PROJECTILE, 0x1205, bytes(16))
        consumed = packet(traces.CONSUME_ITEM, ACTOR, bytes(5))
        self.write({"dir": "S->C", "payload": data.hex()} for data in [activated, flare, consumed])
        spec = self.spec(
            rows=(0, 2),
            opcodes=(traces.ITEM_ACTIVATED, traces.FIRE_POINT_PROJECTILE, traces.CONSUME_ITEM),
            target=None,
        )
        sequence = traces.expected_sequence(self.capture, spec, self.names)
        self.assertEqual(
            [(entry["opcode"], entry["actor"]) for entry in sequence],
            [
                (self.names[traces.ITEM_ACTIVATED], "subject"),
                (self.names[traces.FIRE_POINT_PROJECTILE], "any"),
                (self.names[traces.CONSUME_ITEM], "subject"),
            ],
        )

    def test_projectile_operand_filter_keeps_matching_shots_without_target(self):
        dash = packet(traces.FIRE_PROJECTILE, 0x1A87, struct.pack(">IfH3B", 0x1813FA9A, 0.0, 187, 5, 5, 17))
        self.write([{"dir": "S->C", "payload": dash.hex()}])
        spec = self.spec(
            rows=(0, 0),
            opcodes=(traces.FIRE_PROJECTILE,),
            target=None,
            projectile_operands=frozenset({187}),
        )
        sequence = traces.expected_sequence(self.capture, spec, self.names)
        self.assertEqual(
            [(entry["opcode"], entry["actor"], entry["matcher"]) for entry in sequence],
            [(self.names[traces.FIRE_PROJECTILE], "any", {"kind": "projectile", "operand": 187})],
        )

    def test_ally_and_target_impacts_are_filtered_to_subject_source(self):
        ally, bystander = 0x5DD, 0x5DF
        self.write(
            {"dir": "S->C", "payload": data.hex()}
            for data in [
                buff(ACTOR, 716, 4764),
                removal(traces.CANCEL_BUFF, ACTOR, 4764),
                impact(ally, bystander),
                impact(ally, ACTOR),
                buff(ally, 713),
                impact(OTHER, ACTOR),
            ]
        )
        spec = self.spec(
            rows=(1, 5),
            opcodes=(traces.CANCEL_BUFF, traces.HEALTH_IMPACT, traces.APPLY_BUFF_COMPACT),
            buffs=frozenset({713, 716}),
            ally=ally,
            ally_opcodes=(traces.HEALTH_IMPACT, traces.APPLY_BUFF_COMPACT),
            target=OTHER,
            forbidden=((traces.MODIFY_ATTRIBUTE, None),),
        )
        built = traces.build(self.capture, spec, self.names)
        self.assertEqual(
            [(entry["opcode"], entry["actor"], entry["matcher"]) for entry in built["expected_sequence"]],
            [
                (self.names[traces.CANCEL_BUFF], "subject", {"kind": "buff", "definition": 716}),
                (self.names[traces.HEALTH_IMPACT], "ally", {"kind": "any"}),
                (self.names[traces.APPLY_BUFF_COMPACT], "ally", {"kind": "buff", "definition": 713}),
                (self.names[traces.HEALTH_IMPACT], "target", {"kind": "any"}),
            ],
        )
        self.assertEqual(
            built["forbidden_opcodes"],
            [{"opcode": self.names[traces.MODIFY_ATTRIBUTE], "definition": None}],
        )

    def test_death_reveal_on_target_and_single_row_buff_cancel(self):
        self.write(
            {"dir": "S->C", "payload": data.hex()}
            for data in [
                buff(ACTOR, 173, 15866),
                packet(traces.ACTOR_DEATH, OTHER, bytes(4)),
                buff(OTHER, 61, 10134),
                removal(traces.CANCEL_BUFF, ACTOR, 15866),
            ]
        )
        death_spec = self.spec(
            rows=(1, 2),
            opcodes=(traces.ACTOR_DEATH, traces.APPLY_BUFF_COMPACT),
            buffs=frozenset({61}),
            target=OTHER,
            target_opcodes=(traces.ACTOR_DEATH, traces.APPLY_BUFF_COMPACT),
        )
        self.assertEqual(
            [(e["opcode"], e["actor"], e["matcher"]) for e in traces.expected_sequence(self.capture, death_spec, self.names)],
            [
                (self.names[traces.ACTOR_DEATH], "target", {"kind": "any"}),
                (self.names[traces.APPLY_BUFF_COMPACT], "target", {"kind": "buff", "definition": 61}),
            ],
        )
        exit_spec = self.spec(
            rows=(3, 3),
            opcodes=(traces.CANCEL_BUFF,),
            buffs=frozenset({173}),
            forbidden=((traces.CANCEL_BUFF, 174),),
        )
        built = traces.build(self.capture, exit_spec, self.names)
        self.assertEqual(
            [(e["opcode"], e["actor"], e["matcher"]) for e in built["expected_sequence"]],
            [(self.names[traces.CANCEL_BUFF], "subject", {"kind": "buff", "definition": 173})],
        )
        self.assertEqual(
            built["forbidden_opcodes"],
            [{"opcode": self.names[traces.CANCEL_BUFF], "definition": 174}],
        )

    def test_rise_camps_and_outer_turrets_bind_distinct_self_sight(self):
        def sight(definition, handle, source=ACTOR):
            return packet(traces.APPLY_BUFF_COMPACT, ACTOR, struct.pack(">IHIH", source, 0x4066, handle, definition))

        play = packet(traces.PLAY_TARGET_ABILITY, ACTOR, struct.pack(">IB", OTHER, 10))
        local = sight(traces.REVEALED, 10117)
        team = sight(traces.GLOBALLY_VISIBLE, 10118)

        def extract(template, *grants):
            spawn = packet(traces.ENTITY_SPAWN, template, struct.pack(">II", 0, OTHER))
            self.write({"payload": p.hex()} for p in (spawn, play, *grants))
            structure = template == 340
            spec = self.canonical("rise_alpha_outer_28778" if structure else "rise_tony_big_bear_14107",
                                  rows=(1, 3 if structure else 2), target=OTHER,
                                  pre_state=traces.state(world_template=template))
            return traces.build(self.capture, spec, self.names)

        for template in (326, 327):
            fixture = extract(template, local)
            self.assertEqual(fixture["source_lines"], [1, 2])
            self.assertEqual(fixture["expected_sequence"][1]["capture_instance"], 10117)
            self.assertEqual(fixture["forbidden_opcodes"],
                             [{"opcode": self.names[traces.APPLY_BUFF_COMPACT], "definition": traces.GLOBALLY_VISIBLE}])
        fixture = extract(340, local, team)
        self.assertEqual(fixture["source_lines"], [1, 3])
        self.assertEqual([(e["matcher"]["definition"], e["capture_instance"], e["duration_bits"])
                          for e in fixture["expected_sequence"][1:]], [(61, 10117, 0x4066), (66, 10118, 0x4066)])
        for invalid in [(team, local), (local, sight(66, 10118, OTHER)), (local, sight(66, 10117)),
                        (sight(61, 0), team), (local,)]:
            with self.subTest(invalid=invalid), self.assertRaises(traces.CaptureError):
                extract(340, *invalid)

    def test_turret_contact_rejects_another_attackers_impact(self):
        spawn = packet(traces.ENTITY_SPAWN, 340, struct.pack(">II", 0, OTHER))
        play = packet(traces.PLAY_TARGET_ABILITY, ACTOR, struct.pack(">IB", OTHER, 10))
        grants = [packet(traces.APPLY_BUFF_COMPACT, ACTOR, struct.pack(">IHIH", ACTOR, 0x4066, handle, definition))
                  for handle, definition in [(100, traces.REVEALED), (101, traces.GLOBALLY_VISIBLE)]]
        spec = self.canonical("rise_alpha_outer_28416", rows=(1, 4), target=OTHER)
        self.write({"payload": p.hex()} for p in [spawn, play, *grants, impact(OTHER, ACTOR + 1)])
        with self.assertRaisesRegex(traces.CaptureError, "missing final impact"):
            traces.build(self.capture, spec, self.names)

    def test_turret_stop_must_belong_to_the_releasing_bot(self):
        spec = self.canonical("rise_inara_outer_26170", rows=(1, 5), target=OTHER)
        self.assertEqual((spec.viewer, spec.pre_state["subject_seat"]), ("teammate", 2))
        self.assertEqual(spec.rows, (1, 5))
        self.write({"payload": packet(traces.STOP_ACTOR, OTHER, bytes(16)).hex()} for _ in range(6))
        with self.assertRaisesRegex(traces.CaptureError, "missing attacker stop"):
            traces.build(self.capture, spec, self.names)

    def test_opposing_income_requires_two_complete_ordered_payments(self):
        spec = self.canonical("aral_ff8a_lyra_then_alpha_6074", target=OTHER, pre_state=traces.state())

        def receipts(order):
            self.write({"payload": packet(traces.MODIFY_RESOURCE, actor,
                                          struct.pack(">fBBBB", 1.5, resource, 0, 1, 0)).hex()}
                       for actor, resource in order)
            setup = spec.pre_state.copy()
            traces.prepare_opposing_income(self.capture, spec._replace(rows=(0, len(order) - 1)), setup)
            return setup

        first = [(OTHER, r) for r in (traces.HEALTH, traces.GOLD, traces.XP)]
        second = [(ACTOR, r) for r in (traces.GOLD, traces.XP, traces.ENERGY)]
        setup = receipts(first + second)
        self.assertEqual((setup["target_hp"], setup["energy"]), (500., 50.))
        self.assertIsNone(setup["hp"])
        self.assertNotIn("target_energy", setup)
        for invalid in (second + first, first[:-1] + second, first + second + second, first + second[1:]):
            with self.subTest(order=invalid), self.assertRaisesRegex(traces.CaptureError, "settlement order"):
                receipts(invalid)

    def test_opposing_income_windows_use_distinct_settlements(self):
        previous = {}
        for spec in sorted(traces.SLICES, key=lambda s: s.rows):
            if spec.action["kind"] == "income_tick" and spec.target is not None:
                self.assertGreater(spec.rows[0], previous.get(spec.capture, -1), spec.id)
                previous[spec.capture] = spec.rows[1]

    def test_series_requires_two_matching_receipts_on_each_side(self):
        spec = self.canonical("aral_b98d_inara_amael_series_4034", target=OTHER, pre_state=traces.state())

        def payment(actor, resource, delta=1., mode=0):
            return packet(traces.MODIFY_RESOURCE, actor, struct.pack(">fBBBB", delta, resource, mode, 1, 0))

        def prepare(rows):
            self.write({"payload": row.hex()} for row in rows)
            setup = spec.pre_state.copy()
            traces.prepare_opposing_series(self.capture, spec._replace(rows=(0, len(rows) - 1)), setup)
            return setup

        first = [payment(OTHER, r) for r in (traces.HEALTH, traces.GOLD, traces.XP)]
        second = [payment(ACTOR, r) for r in (traces.GOLD, traces.XP, traces.ENERGY)]
        pulse = first + second
        setup = prepare(pulse + [level_up(999, 1)] + pulse)
        self.assertEqual((setup["target_missing_hp"], setup["energy"]), (40., 50.))
        self.assertIsNone(setup["hp"])
        self.assertNotIn("target_energy", setup)
        for tail in (pulse[:-1], second + first, first + pulse, [level_up(OTHER, 1)] + pulse,
                     [payment(OTHER, traces.HEALTH, -1.)] + pulse[1:],
                     [payment(OTHER, traces.HEALTH, mode=1)] + pulse[1:]):
            with self.subTest(tail=tail), self.assertRaises(traces.CaptureError):
                prepare(pulse + tail)

    def test_opposing_series_never_reuses_a_payment_for_the_same_pair(self):
        previous = {}
        for spec in sorted(traces.SLICES, key=lambda s: s.rows):
            if spec.action["kind"] == "opposing_series":
                key = spec.capture, spec.actor, spec.target
                self.assertGreater(spec.rows[0], previous.get(key, -1), spec.id)
                previous[key] = spec.rows[1]

    def test_distinct_capture_ranges(self):
        # Two scenarios can inspect different aspects of the same captured rows.
        ranges = {}
        for spec in traces.SLICES:
            ranges.setdefault((spec.capture, spec.rows), set()).add(spec.id)
        exceptions = {
            (traces.ARAL, (83264, 83268)): {"aral_item_sell_hourglass", "aral_lyra_sell_hourglass_quarter"},
            (traces.RISE, (12855, 12858)): {"rise_solo_hero_respawn", "rise_solo_baron_respawn"},
        }
        for key, ids in ranges.items():
            if len(ids) > 1:
                self.assertEqual(ids, exceptions.get(key), key)

    def test_checked_in_fixtures_cover_every_slice(self):
        self.assertEqual(len(traces.SLICES), len({spec.id for spec in traces.SLICES}))
        fixtures = {path.stem for path in (traces.ROOT / traces.FIXTURES).glob("*.json")}
        self.assertGreaterEqual(len(fixtures), 150)
        self.assertEqual(fixtures, {spec.id for spec in traces.SLICES})

    def test_catalogue_covers_regression_families(self):
        self.assertEqual(len({s.capture for s in traces.SLICES}), 8)
        regen = {s.subject_hero for s in traces.SLICES if "_regen_" in s.id and s.check_delta_bits}
        self.assertTrue({"Baron", "Varya", "Inara"} <= regen)
        self.assertTrue(any(s.reused_controllers for s in traces.SLICES))
        self.assertTrue(any(s.pre_state.get("rose_chain") for s in traces.SLICES))


if __name__ == "__main__":
    unittest.main()
