#!/usr/bin/env python3
"""Offline tests for the Frida client oracle. No client or game window is needed."""

import io
import json
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import frida_client_oracle as oracle  # noqa: E402
import verify_wire_contract as wire  # noqa: E402
from frida_client_oracle import ClientRva, ComparedField, HeroSpawnOffset  # noqa: E402

HERO = 1500
ENEMY = 1501
SLOT = 3
TEMPLATE = 244
GROWTH = {TEMPLATE: oracle.LevelGrowth(100.0, 40.0)}
CLIENT_EPOCH_MS = 1_700_000_000_000.0
PERSISTENT_BUFF = 7001
TIMED_BUFF = 7002
UNLISTED_DEFINITION = 60000
HALF_MINUS_ONE = 0xBC00
HALF_FIVE = 0x4500


def hero_spawn(actor=HERO, hp=800.0, max_hp=1000.0, energy=300.0, max_energy=400.0,
               barrier=0.0, position=(10.0, 1.0, 20.0), level=1.0,
               hp_flat=0.0, hp_amp=0.0, max_alt_hp=0.0, team=1, alt_hp=0.0):
    body = bytearray(746)

    def put(form, offset, *values):
        struct.pack_into(form, body, offset, *values)

    put(">I", HeroSpawnOffset.TEMPLATE, TEMPLATE)
    put(">I", HeroSpawnOffset.ACTOR, actor)
    put(">I", HeroSpawnOffset.TEAM, team)
    put(">3f", HeroSpawnOffset.POSITION, *position)
    put(">4f", HeroSpawnOffset.HP, hp, max_hp, hp_flat, hp_amp)
    put(">2f", HeroSpawnOffset.ALT_HP, alt_hp, max_alt_hp)
    put(">2f", HeroSpawnOffset.ENERGY, energy, max_energy)
    put(">f", HeroSpawnOffset.LEVEL, level)
    put(">f", HeroSpawnOffset.BARRIER, barrier)
    body[HeroSpawnOffset.SLOT] = SLOT
    return bytes(body)


def match_settings(local_actor=HERO, mode=oracle.ARAL_CASUAL_MODE):
    body = bytearray(101)
    struct.pack_into(">I", body, 0, local_actor)
    body[oracle.MATCH_SETTINGS_MODE_OFFSET:oracle.MATCH_SETTINGS_MODE_OFFSET + len(mode)] = mode
    return bytes(body)


def resource(value, index, set_mode=0, actor=HERO):
    return struct.pack(">IfBBBB", actor, value, index, set_mode, 0, 0)


def attribute(value, index=0, layer=1, set_mode=0, actor=HERO):
    return struct.pack(">IIfBBB", actor, 0xFFFFFFFF, value, index, layer, set_mode)


def impact(operand, actor=HERO):
    return struct.pack(">IIfHBB", actor, ENEMY, operand, 0, 0, 0)


def placed(x, y, z, actor=HERO):
    return struct.pack(">I3fB", actor, x, y, z, 0)


def grant(instance, definition=UNLISTED_DEFINITION, duration=HALF_MINUS_ONE, source=HERO):
    return struct.pack(">IIHIH", HERO, source, duration, instance, definition)


def record(at, opcode, body):
    return wire.VGR_HEADER.pack(at, len(body) + 2, opcode) + body


def model_of(*records):
    model = oracle.WireHeroModel(GROWTH)
    for at, opcode, body in records:
        model.apply(at, opcode, body)
    return model


def client_row(**changes):
    row = {
        "actor_id": HERO, "pos": [10.0, 1.0, 20.0], "hp": 800.0, "max_hp": 1000.0,
        "energy": 300.0, "max_energy": 400.0, "barrier": 0.0, "fortified": 0.0,
        "gold": 0.0, "level": 1, "active_buffs": [],
    }
    row.update(changes)
    return row


def client_ms(at):
    return CLIENT_EPOCH_MS + at * 1000.0


def snapshot(at, *rows):
    return {"type": "snapshot", "trigger": "tick", "op": 0, "ts": client_ms(at), "actors": list(rows)}


def anchor(at, actor=HERO, op=wire.OP_HERO_SPAWN):
    return {"type": "anchor", "seq": 1, "ts": client_ms(at), "op": op, "actor_id": actor}


RX_ERROR = {"type": "rx_error", "seq": 9, "ts": client_ms(1.0), "opcode": 0x0441, "len": 14, "hex_head": "0441"}


def trace_of(*messages):
    trace = oracle.ClientTrace()
    for message in messages:
        trace.ingest(message)
    return trace


def pe_image(machine=oracle.PE_MACHINE_I386, image_base=oracle.CLIENT_IMAGE_BASE, text_size=0x00E08C6C):
    raw = bytearray(0x400)
    raw[:2] = b"MZ"
    struct.pack_into("<I", raw, 0x3C, 0x80)
    raw[0x80:0x84] = b"PE\0\0"
    struct.pack_into("<HH", raw, 0x84, machine, 2)
    struct.pack_into("<H", raw, 0x80 + 20, 0xE0)
    optional = 0x80 + 24
    struct.pack_into("<H", raw, optional, oracle.PE32_MAGIC)
    struct.pack_into("<I", raw, optional + 28, image_base)
    struct.pack_into("<8sII", raw, optional + 0xE0, b".text", text_size, 0x1000)
    struct.pack_into("<8sII", raw, optional + 0xE0 + 40, b".data", 0x007EF884, 0x014FE000)
    return bytes(raw)


class ClientBuildTests(unittest.TestCase):
    def test_expected_layout_is_accepted(self):
        oracle.validate_layout(oracle.parse_pe(pe_image()))

    def test_other_layouts_are_refused(self):
        for raw, reason in (
            (pe_image(machine=0x8664), "machine"),
            (pe_image(image_base=0x10000000), "image base"),
            (pe_image(text_size=0x1000), "outside .text"),
            (b"MZ", "truncated"),
            (b"not a PE", "MZ signature"),
        ):
            with self.subTest(reason), self.assertRaisesRegex(oracle.ClientBuildError, reason):
                oracle.validate_layout(oracle.parse_pe(raw))

    def test_another_build_is_refused_by_hash(self):
        with tempfile.TemporaryDirectory() as folder:
            client = Path(folder) / "Vainglory.exe"
            client.write_bytes(pe_image())
            with self.assertRaisesRegex(oracle.ClientBuildError, "SHA-256"):
                oracle.verify_client(client)
            with self.assertRaisesRegex(oracle.ClientBuildError, "not found"):
                oracle.verify_client(client.with_name("missing.exe"))

    @unittest.skipUnless(oracle.DEFAULT_CLIENT.is_file(), "the 4.13.0 client is not on this machine")
    def test_installed_client_is_the_supported_build(self):
        self.assertEqual(oracle.verify_client(oracle.DEFAULT_CLIENT), oracle.CLIENT_SHA256)

    def test_agent_and_runner_use_the_same_addresses(self):
        source = oracle.AGENT_PATH.read_text(encoding="utf-8")
        table = re.search(r"const Rva = Object\.freeze\(\{(.*?)\}\)", source, re.S).group(1)
        agent = {name: int(value, 16) for name, value in re.findall(r"(\w+): (0x[0-9A-F]+)", table)}
        self.assertEqual(agent, {rva.name: int(rva) for rva in ClientRva})


class TraceTests(unittest.TestCase):
    def test_every_message_kind_is_ingested(self):
        trace = trace_of(
            anchor(0.0), snapshot(0.0, client_row(active_buffs=[5])), RX_ERROR,
            {"type": "counters", "ts": 0, "rx_total": 3, "opcode_counts": {"1011": 2, "1054": 1}},
            {"type": "agent_error", "ts": 0, "context": "dump", "message": "access violation"},
            {"type": "buff_diagnostic", "ts": 0},
        )
        self.assertEqual(trace.snapshots[0].actors[0].active_buffs, {5})
        self.assertEqual(trace.rx_errors[0].opcode, 0x0441)
        self.assertEqual(trace.opcode_counts, {0x03F3: 2, 0x041E: 1})
        self.assertEqual(trace.rx_total, 3)
        self.assertEqual(trace.agent_errors, ["dump: access violation"])

    def test_malformed_messages_are_rejected(self):
        for message in ({"type": "surprise"}, {}, {"type": "snapshot", "ts": 1}, {"type": "rx_error"}):
            with self.subTest(message), self.assertRaises(ValueError):
                trace_of(message)

    def test_file_errors_name_the_line(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "trace.jsonl"
            path.write_text(json.dumps(anchor(0.0)) + "\n\n{broken\n", encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "trace.jsonl:3"):
                oracle.load_trace(path)

    def test_recorder_writes_jsonl_and_alerts_on_decode_errors(self):
        output, alerts = io.StringIO(), io.StringIO()
        recorder = oracle.TraceRecorder(output, alerts)
        recorder.on_message({"type": "send", "payload": snapshot(0.0, client_row())}, None)
        self.assertEqual(alerts.getvalue(), "")
        recorder.on_message({"type": "send", "payload": RX_ERROR}, None)
        recorder.on_message({"type": "error", "description": "TypeError: x"}, None)
        kinds = [json.loads(line)["type"] for line in output.getvalue().splitlines()]
        self.assertEqual(kinds, ["snapshot", "rx_error", "agent_error"])
        self.assertIn("RX ERROR seq=9 opcode=0x0441 len=14 head=0441", alerts.getvalue())
        self.assertIn("TypeError: x", alerts.getvalue())

    def test_one_decode_error_fails_a_run(self):
        self.assertTrue(oracle.build_report(trace_of(snapshot(0.0, client_row()))).passed)
        report = oracle.build_report(trace_of(snapshot(0.0, client_row()), RX_ERROR))
        self.assertFalse(report.passed)
        self.assertIn("1 packets were rejected", report.failures()[0])

    def test_a_run_without_snapshots_fails(self):
        self.assertFalse(oracle.build_report(trace_of()).passed)


class ModelTests(unittest.TestCase):
    def after(self, *records):
        return model_of((0.0, wire.OP_HERO_SPAWN, hero_spawn(barrier=50.0)), *records).heroes[HERO]

    def test_spawn_fields(self):
        hero = self.after()
        self.assertEqual((hero.hp, hero.max_hp, hero.energy, hero.max_energy), (800, 1000, 300, 400))
        self.assertEqual((hero.barrier, hero.position, hero.level), (50, (10, 1, 20), 1))

    def test_damage_uses_barrier_then_half_from_fortified(self):
        hero = self.after(
            (1.0, wire.OP_MOD_RES, resource(30.0, oracle.ResourceIndex.FORTIFIED)),
            (1.0, wire.OP_HEALTH_IMPACT, impact(-150.0)),
        )
        # 150 - 50 barrier = 100; fortified takes min(30, 50); 70 reaches health.
        self.assertEqual((hero.barrier, hero.fortified, hero.hp), (0, 0, 730))

    def test_resource_changes_are_clamped(self):
        self.assertEqual(self.after((1.0, wire.OP_MOD_RES, resource(500.0, 0))).hp, 1000)
        self.assertEqual(self.after((1.0, wire.OP_MOD_RES, resource(-900.0, 2))).energy, 0)
        self.assertEqual(self.after((1.0, wire.OP_MOD_RES, resource(123.0, 0, set_mode=1))).hp, 123)

    def test_item_health_raises_both_values(self):
        # 800 / 1000 * 1150 = 920 (proportional scaling on positive 0x041C delta).
        hero = self.after((1.0, wire.OP_MOD_ATTR, attribute(150.0)))
        self.assertAlmostEqual(hero.hp, 920.0)
        self.assertAlmostEqual(hero.max_hp, 1150.0)

    def test_restated_layers_keep_the_total(self):
        hero = self.after(
            (1.0, wire.OP_MOD_ATTR, attribute(150.0)),
            (2.0, wire.OP_MOD_ATTR, attribute(0.0, layer=1, set_mode=1)),
            (2.0, wire.OP_MOD_ATTR, attribute(0.0, layer=2, set_mode=1)),
            (2.0, wire.OP_MOD_ATTR, attribute(1150.0, layer=0, set_mode=1)),
        )
        self.assertAlmostEqual(hero.hp, 920.0)
        self.assertAlmostEqual(hero.max_hp, 1150.0)

    def test_attribute_scaling_on_gain_and_clamp_only_on_loss_or_set(self):
        # Base 100, flat 50, amp 0.5 -> max 225, current 90 (matches handler_rules.rs).
        base_spawn = hero_spawn(hp=90.0, max_hp=100.0, hp_flat=50.0, hp_amp=0.5)
        for layer, value, set_mode, expected in (
            (1, 50.0, 0, 90.0 + 90.0 * (75.0 / 225.0)),
            (2, 0.5, 0, 90.0 + 90.0 * (75.0 / 225.0)),
            (1, -50.0, 0, 90.0),
            (0, -90.0, 0, 90.0),
            (0, 0.0, 1, 75.0),
        ):
            with self.subTest((layer, value, set_mode)):
                hero = model_of(
                    (0.0, wire.OP_HERO_SPAWN, base_spawn),
                    (1.0, wire.OP_MOD_ATTR, attribute(value, index=0, layer=layer, set_mode=set_mode)),
                ).heroes[HERO]
                self.assertAlmostEqual(hero.hp, expected, places=4)
        # Positive energy attribute gain also scales proportionally; loss only clamps.
        en_hero = self.after(
            (1.0, wire.OP_MOD_ATTR, attribute(100.0, index=2, layer=1, set_mode=0)),
            (2.0, wire.OP_MOD_ATTR, attribute(-200.0, index=2, layer=1, set_mode=0)),
        )
        # 300/400 * 500 = 375, then max drops to 300 -> clamped to 300 (not 175).
        self.assertAlmostEqual(en_hero.energy, 300.0)
        self.assertAlmostEqual(en_hero.max_energy, 300.0)
        # 0-HP actor gains no HP from positive 0x041C.
        zero = model_of(
            (0.0, wire.OP_HERO_SPAWN, hero_spawn(hp=0.0, max_hp=1000.0)),
            (1.0, wire.OP_MOD_ATTR, attribute(200.0)),
        ).heroes[HERO]
        self.assertEqual((zero.hp, zero.max_hp), (0.0, 1200.0))

    def test_level_up_keeps_the_filled_fraction(self):
        hero = self.after((1.0, wire.OP_LEVEL_UP, struct.pack(">II", HERO, 1)))
        self.assertEqual((hero.level, hero.max_hp, hero.max_energy), (2, 1100, 440))
        self.assertAlmostEqual(hero.hp, 880)
        self.assertAlmostEqual(hero.energy, 330)

    def test_level_up_caps_at_twelve_scales_with_amp_and_updates_respawn_refill(self):
        # Level 10 + 5 levels -> capped to +2 levels (level 12), with amp 0.5.
        spawn = hero_spawn(hp=75.0, max_hp=100.0, hp_amp=0.5, energy=150.0, max_energy=300.0, level=10.0)
        model = model_of(
            (0.0, wire.OP_HERO_SPAWN, spawn),
            (1.0, wire.OP_LEVEL_UP, struct.pack(">II", HERO, 5)),
        )
        hero = model.heroes[HERO]
        # old_max_hp = 150, share = 0.5, base += 200 -> new_max_hp = 450, hp = 75 + 100*1.5*0.5*2 = 225.
        self.assertEqual(hero.level, 12)
        self.assertAlmostEqual(hero.max_hp, 450.0)
        self.assertAlmostEqual(hero.hp, 225.0)
        self.assertAlmostEqual(hero.max_energy, 380.0)
        self.assertAlmostEqual(hero.energy, 190.0)
        # Extra LevelUp at cap 12 is a no-op; respawn refills to the new max pools.
        model.apply(2.0, wire.OP_LEVEL_UP, struct.pack(">II", HERO, 3))
        model.apply(3.0, wire.OP_ACTOR_DEATH, struct.pack(">II", HERO, ENEMY))
        model.apply(4.0, wire.OP_ACTOR_RESPAWN, struct.pack(">I3f", HERO, 2.0, 0.0, 3.0))
        back = model.heroes[HERO]
        self.assertEqual(back.level, 12)
        self.assertAlmostEqual(back.hp, 450.0)
        self.assertAlmostEqual(back.energy, 380.0)

    def test_fortified_health_never_absorbs_more_than_current_hp(self):
        hero = model_of(
            (0.0, wire.OP_HERO_SPAWN, hero_spawn(hp=10.0, max_hp=1000.0)),
            (1.0, wire.OP_MOD_RES, resource(100.0, oracle.ResourceIndex.FORTIFIED)),
            (1.0, wire.OP_HEALTH_IMPACT, impact(-60.0)),
        ).heroes[HERO]
        self.assertEqual((hero.hp, hero.fortified), (0.0, 90.0))

    def test_fortified_health_decays_only_on_signed_wire_deltas_and_prevents_phantom_absorption(self):
        # Native client holds fortified health unchanged across elapsed time until
        # an explicit signed negative 0x041D res=5 or 0x041E damage arrives.
        model = model_of(
            (0.0, wire.OP_HERO_SPAWN, hero_spawn(hp=800.0, max_hp=1000.0)),
            (1.0, wire.OP_MOD_RES, resource(120.0, oracle.ResourceIndex.FORTIFIED)),
            # 10 seconds pass with no res=5 packet -> still 120.0 (no local decay).
            (11.0, wire.OP_HEALTH_IMPACT, impact(-100.0)),
        )
        mid = model.heroes[HERO]
        # 50% of 100 = 50 absorbed by fortified; 50 reaches HP -> (750, 70).
        self.assertEqual((mid.hp, mid.fortified), (750.0, 70.0))
        # Server decays fortified via signed negative 0x041D res=5 (-30, then -40 expiry).
        model.apply(12.0, wire.OP_MOD_RES, resource(-30.0, oracle.ResourceIndex.FORTIFIED))
        self.assertEqual(model.heroes[HERO].fortified, 40.0)
        model.apply(13.0, wire.OP_MOD_RES, resource(-50.0, oracle.ResourceIndex.FORTIFIED))
        self.assertEqual(model.heroes[HERO].fortified, 0.0)
        # Subsequent 0x041E hits HP in full with zero phantom fortified absorption.
        model.apply(13.0, wire.OP_HEALTH_IMPACT, impact(-100.0))
        after = model.heroes[HERO]
        self.assertEqual((after.hp, after.fortified), (650.0, 0.0))

    def test_fortified_health_vgr_snapshot_comparison_tracks_signed_decay(self):
        with tempfile.TemporaryDirectory() as folder:
            vgr_path = Path(folder) / "fortified.vgr"
            vgr_path.write_bytes(
                record(0.0, wire.OP_HERO_SPAWN, hero_spawn(hp=800.0, max_hp=1000.0))
                + record(1.0, wire.OP_MOD_RES, resource(100.0, oracle.ResourceIndex.FORTIFIED))
                + record(2.0, wire.OP_HEALTH_IMPACT, impact(-80.0))
                + record(4.0, wire.OP_MOD_RES, resource(-60.0, oracle.ResourceIndex.FORTIFIED))
                + record(5.0, wire.OP_HEALTH_IMPACT, impact(-100.0))
            )
            model = oracle.load_vgr(vgr_path)
            fixture = Path(__file__).parent / "fixtures" / "oracle_state.jsonl"
            base = json.loads(fixture.read_text(encoding="utf-8"))

            def snap(at, hp, fortified):
                row = json.loads(json.dumps(base))
                row.update(time_s=at, tick=round(at * 20))
                row["actors"][0].update(hp=hp, barrier=0.0, fortified=fortified, buff_defs=[])
                return oracle.StateSnapshot(
                    at, tuple(oracle.ClientActor.from_row(a) for a in row["actors"]), row["tick"]
                )

            server = [
                snap(1.0, 800.0, 100.0),
                snap(2.0, 760.0, 60.0),
                snap(3.5, 760.0, 60.0),
                snap(4.0, 760.0, 0.0),
                snap(5.0, 660.0, 0.0),
            ]
            report = oracle.compare_server_vs_client_snapshots(server, model)
            self.assertTrue(report["passed"], report)
            self.assertEqual(report["violations"], 0)

    def test_health_impact_heal_clamps_and_zero_hp_ignores_impacts_and_deltas(self):
        healed = self.after((1.0, wire.OP_HEALTH_IMPACT, impact(500.0)))
        self.assertEqual((healed.hp, healed.barrier), (1000.0, 50.0))
        # At 0 HP: both heal/damage HealthImpact and HP resource delta are ignored; set_mode=1 applies.
        model = model_of(
            (0.0, wire.OP_HERO_SPAWN, hero_spawn(hp=0.0, max_hp=1000.0, barrier=30.0)),
            (1.0, wire.OP_HEALTH_IMPACT, impact(50.0)),
            (1.0, wire.OP_HEALTH_IMPACT, impact(-20.0)),
            (1.0, wire.OP_MOD_RES, resource(25.0, oracle.ResourceIndex.HP, set_mode=0)),
        )
        self.assertEqual((model.heroes[HERO].hp, model.heroes[HERO].barrier), (0.0, 30.0))
        model.apply(2.0, wire.OP_MOD_RES, resource(25.0, oracle.ResourceIndex.HP, set_mode=1))
        self.assertEqual(model.heroes[HERO].hp, 25.0)

    def test_dead_actor_resource_gates_and_fortified_unbounded(self):
        model = model_of(
            (0.0, wire.OP_HERO_SPAWN, hero_spawn(energy=0.0, max_energy=100.0)),
            (1.0, wire.OP_ACTOR_DEATH, struct.pack(">II", HERO, ENEMY)),
            (1.0, wire.OP_MOD_RES, resource(40.0, oracle.ResourceIndex.ENERGY, set_mode=0)),
            (1.0, wire.OP_MOD_RES, resource(5000.0, oracle.ResourceIndex.FORTIFIED, set_mode=0)),
        )
        self.assertEqual((model.heroes[HERO].energy, model.heroes[HERO].fortified), (0.0, 5000.0))
        model.apply(2.0, wire.OP_MOD_RES, resource(400.0, oracle.ResourceIndex.ENERGY, set_mode=1))
        model.apply(2.0, wire.OP_MOD_RES, resource(-5.0, oracle.ResourceIndex.FORTIFIED, set_mode=1))
        self.assertEqual((model.heroes[HERO].energy, model.heroes[HERO].fortified), (100.0, 0.0))

    def test_life_state_machine_stop_dash_and_respawn_shields(self):
        model = model_of((0.0, wire.OP_HERO_SPAWN, hero_spawn()))
        start = model.heroes[HERO].position
        # ActorDead while Alive is ignored.
        model.apply(1.0, wire.OP_ACTOR_DEAD, struct.pack(">I", HERO))
        self.assertEqual(model.heroes[HERO].life, oracle.LifeState.ALIVE)
        # Forced move ignores MoveToCorrection until stopped.
        model.apply(1.5, wire.OP_AUTO_MOVE, struct.pack(">I", HERO))
        model.apply(1.6, wire.OP_MOVE_CORR, struct.pack(">I2f", HERO, 99.0, 88.0))
        self.assertEqual(model.heroes[HERO].position, start)
        model.apply(1.7, wire.OP_STOP_ACTOR, placed(12.0, 1.0, 22.0))
        model.apply(1.8, wire.OP_MOVE_CORR, struct.pack(">I2f", HERO, 14.0, 24.0))
        self.assertEqual(model.heroes[HERO].position, (14.0, 1.0, 24.0))
        # Dying/Dead actors ignore StopActor; ActorDeath ignored once Dying/Dead.
        model.apply(2.0, wire.OP_ACTOR_DEATH, struct.pack(">II", HERO, ENEMY))
        model.apply(2.1, wire.OP_STOP_ACTOR, placed(5.0, 0.0, 5.0))
        self.assertEqual((model.heroes[HERO].life, model.heroes[HERO].position), (oracle.LifeState.DYING, (14.0, 1.0, 24.0)))
        model.apply(2.2, wire.OP_MOD_RES, resource(40.0, oracle.ResourceIndex.BARRIER))
        model.apply(2.3, wire.OP_ACTOR_DEAD, struct.pack(">I", HERO))
        model.apply(2.4, wire.OP_ACTOR_DEATH, struct.pack(">II", HERO, ENEMY))
        model.apply(2.5, wire.OP_STOP_ACTOR, placed(5.0, 0.0, 5.0))
        self.assertEqual((model.heroes[HERO].life, model.heroes[HERO].barrier), (oracle.LifeState.DEAD, 40.0))
        # Respawn restores Alive + full HP/Energy and preserves shields granted to the corpse.
        model.apply(3.0, wire.OP_ACTOR_RESPAWN, struct.pack(">I3f", HERO, 1.0, 0.0, 2.0))
        back = model.heroes[HERO]
        self.assertEqual((back.life, back.alive, back.hp, back.energy, back.barrier), (oracle.LifeState.ALIVE, True, 1000.0, 400.0, 40.0))

    def test_actor_undead_switches_to_alt_hp_pool_and_ignores_corpse(self):
        model = model_of(
            (0.0, wire.OP_HERO_SPAWN, hero_spawn(hp=100.0, max_hp=1000.0, max_alt_hp=600.0)),
            (1.0, wire.OP_MOD_ATTR, attribute(150.0, index=oracle.AttributeIndex.MAX_ALT_HP, layer=0)),
            (2.0, oracle.OP_ACTOR_UNDEAD, struct.pack(">I", HERO)),
            (2.5, wire.OP_HEALTH_IMPACT, impact(-100.0)),
            (2.6, wire.OP_HEALTH_IMPACT, impact(500.0)),
        )
        self.assertEqual((model.heroes[HERO].rebooting, model.heroes[HERO].hp, model.heroes[HERO].max_alt_hp), (True, 750.0, 750.0))
        # Dying/Dead actors ignore ActorUndead (0xbfe7a8..0xbfe7d0).
        model.apply(3.0, wire.OP_ACTOR_DEATH, struct.pack(">II", HERO, ENEMY))
        model.apply(3.1, oracle.OP_ACTOR_UNDEAD, struct.pack(">I", HERO))
        self.assertEqual((model.heroes[HERO].rebooting, model.heroes[HERO].hp), (False, 0.0))

    def test_reboot_checkpoint_matches_continuous_damage_and_duplicate_undead(self):
        undead = struct.pack(">I", HERO)
        remaining = struct.unpack(">f", struct.pack(">f", 1413.3663))[0]
        continuous = model_of(
            (0.0, wire.OP_HERO_SPAWN, hero_spawn(alt_hp=2600.0, max_alt_hp=2600.0)),
            (1.0, wire.OP_HEALTH_IMPACT, impact(-1000.0)),
            (1.0, oracle.OP_ACTOR_UNDEAD, undead),
            (2.0, wire.OP_HEALTH_IMPACT, impact(remaining - 2600.0)),
        )
        seek = model_of(
            (2.0, wire.OP_HERO_SPAWN, hero_spawn(hp=0.0, alt_hp=remaining, max_alt_hp=2600.0)),
            (2.0, oracle.OP_ACTOR_UNDEAD, undead),
        )
        for model in (continuous, seek):
            self.assertEqual(model.heroes[HERO].hp, remaining)
            model.apply(2.1, wire.OP_MOD_ATTR, attribute(100.0, index=oracle.AttributeIndex.MAX_ALT_HP))
            model.apply(2.2, oracle.OP_ACTOR_UNDEAD, undead)
            self.assertEqual(model.heroes[HERO].hp, remaining)
            model.apply(3.0, wire.OP_MOD_RES, resource(900.0, oracle.ResourceIndex.HP, set_mode=1))
            self.assertFalse(model.heroes[HERO].rebooting)
            model.apply(4.0, oracle.OP_ACTOR_UNDEAD, undead)
            self.assertEqual(model.heroes[HERO].hp, 2700.0)

    def test_reboot_rejects_empty_pool_and_discards_stale_health(self):
        undead = struct.pack(">I", HERO)
        for current in (0.0, -1.0):
            model = model_of(
                (0.0, wire.OP_HERO_SPAWN, hero_spawn(alt_hp=current, max_alt_hp=600.0)),
                (1.0, oracle.OP_ACTOR_UNDEAD, undead),
            )
            self.assertEqual(model.heroes[HERO].hp, 600.0)
        model = model_of(
            (0.0, wire.OP_HERO_SPAWN, hero_spawn(alt_hp=125.0)),
            (1.0, oracle.OP_ACTOR_UNDEAD, undead),
        )
        self.assertFalse(model.heroes[HERO].rebooting)
        self.assertEqual(model.heroes[HERO].hp, 800.0)
        model.apply(2.0, wire.OP_HERO_SPAWN, hero_spawn(alt_hp=125.0, max_alt_hp=600.0))
        model.apply(3.0, wire.OP_ACTOR_DEATH, struct.pack(">II", HERO, ENEMY))
        self.assertEqual(model.heroes[HERO].alt_hp, 600.0)
        model.apply(4.0, wire.OP_ACTOR_RESPAWN, placed(1.0, 0.0, 2.0))
        model.apply(5.0, oracle.OP_ACTOR_UNDEAD, undead)
        self.assertEqual(model.heroes[HERO].hp, 600.0)

    def test_level_up_while_rebooting_grows_max_hp_without_scaling_alt_hp(self):
        model = model_of(
            (0.0, wire.OP_HERO_SPAWN, hero_spawn(hp=100.0, max_hp=1000.0, max_alt_hp=600.0)),
            (1.0, oracle.OP_ACTOR_UNDEAD, struct.pack(">I", HERO)),
            (1.5, wire.OP_HEALTH_IMPACT, impact(-150.0)),
            (2.0, wire.OP_LEVEL_UP, struct.pack(">II", HERO, 1)),
        )
        hero = model.heroes[HERO]
        self.assertTrue(hero.rebooting)
        self.assertAlmostEqual(hero.hp, 450.0)
        self.assertAlmostEqual(hero.max_hp, 1100.0)
        self.assertAlmostEqual(hero.max_energy, 440.0)

    def test_attach_and_detach_track_orbit_movement_and_landing(self):
        attach_body = struct.pack(">IIII", HERO, 0, 0, ENEMY)
        detach_body = struct.pack(">I3f", HERO, 18.5, 1.0, -2.5)
        model = model_of(
            (0.0, wire.OP_HERO_SPAWN, hero_spawn()),
            (1.0, wire.OP_ORBIT_START, attach_body),
        )
        self.assertIsNone(model.heroes[HERO].settled_at)
        self.assertTrue(model.heroes[HERO].dashing)
        model.apply(1.5, wire.OP_ORBIT_END, detach_body)
        landed = model.heroes[HERO]
        self.assertEqual((landed.settled_at, landed.dashing, landed.position), (1.5, False, (18.5, 1.0, -2.5)))

    def test_aral_casual_fog_masks_hidden_enemies_until_visibility_reveal(self):
        model = model_of(
            (0.0, wire.OP_MATCH_SETTINGS, match_settings(HERO)),
            # Enemy spawns before local hero, matching Casual ARAL reverse spawn order.
            (0.0, wire.OP_HERO_SPAWN, hero_spawn(actor=ENEMY, team=2, hp=900.0, position=(80.0, 1.0, 0.0))),
            (0.0, wire.OP_HERO_SPAWN, hero_spawn(actor=HERO, team=1, hp=800.0, position=(-80.0, 1.0, 0.0))),
        )
        opening = {a.actor_id: a for a in oracle.vgr_sample(model, 0.5).actors}
        self.assertEqual((opening[HERO].hp, opening[HERO].pos.x), (800.0, -80.0))
        self.assertEqual((opening[ENEMY].hp, opening[ENEMY].energy, opening[ENEMY].pos.x), (None, None, None))
        self.assertEqual((opening[ENEMY].max_hp, opening[ENEMY].level), (1000.0, 1))
        # Enemy enters viewer team 1 sight via 0x042B -> bars become verifiable.
        model.apply(1.0, wire.OP_MOD_VIS, struct.pack(">IBBBB", ENEMY, 1, 1, 1, 0))
        model.apply(1.0, wire.OP_MOD_RES, resource(700.0, oracle.ResourceIndex.HP, set_mode=1, actor=ENEMY))
        seen = {a.actor_id: a for a in oracle.vgr_sample(model, 1.0).actors}[ENEMY]
        self.assertEqual((seen.hp, seen.energy), (700.0, 300.0))
        # Enemy leaves sight -> bars masked again.
        model.apply(2.0, wire.OP_MOD_VIS, struct.pack(">IBBBB", ENEMY, 1, 1, 0, 0))
        hidden = {a.actor_id: a for a in oracle.vgr_sample(model, 2.0).actors}[ENEMY]
        self.assertEqual((hidden.hp, hidden.energy, hidden.barrier, hidden.pos.x), (None, None, None, None))
        # Death makes HP=0 globally known; respawn in enemy base re-masks until revealed.
        model.apply(3.0, wire.OP_MOD_VIS, struct.pack(">IBBBB", ENEMY, 1, 1, 1, 0))
        model.apply(3.5, wire.OP_ACTOR_DEATH, struct.pack(">II", ENEMY, HERO))
        model.apply(4.0, wire.OP_ACTOR_RESPAWN, struct.pack(">I3f", ENEMY, 80.0, 1.0, 0.0))
        respawned = {a.actor_id: a for a in oracle.vgr_sample(model, 4.0).actors}[ENEMY]
        self.assertEqual((respawned.hp, respawned.pos.x), (None, None))
        # Dual-layer 0x042B (mask0 | mask1) & state == state:
        # - Attack reveal without normal sight (state=1, masks=[2, 0]) stays hidden.
        model.apply(5.0, wire.OP_MOD_VIS, struct.pack(">IBBBB", ENEMY, 1, 1, 2, 0))
        self.assertIsNone({a.actor_id: a for a in oracle.vgr_sample(model, 5.0).actors}[ENEMY].hp)
        # - Open-ground ScoutCam sight (state=1, masks=[4, 1]) reveals via mask1.
        model.apply(6.0, wire.OP_MOD_VIS, struct.pack(">IBBBB", ENEMY, 1, 1, 4, 1))
        self.assertIsNotNone({a.actor_id: a for a in oracle.vgr_sample(model, 6.0).actors}[ENEMY].hp)
        # - Normal sight outside brush (state=3, masks=[1, 0]) stays hidden.
        model.apply(7.0, wire.OP_MOD_VIS, struct.pack(">IBBBB", ENEMY, 1, 3, 1, 0))
        self.assertIsNone({a.actor_id: a for a in oracle.vgr_sample(model, 7.0).actors}[ENEMY].hp)
        # - Brush ScoutCam sight (state=3, masks=[0, 7]) reveals via mask1.
        model.apply(8.0, wire.OP_MOD_VIS, struct.pack(">IBBBB", ENEMY, 1, 3, 0, 7))
        self.assertIsNotNone({a.actor_id: a for a in oracle.vgr_sample(model, 8.0).actors}[ENEMY].hp)

    def test_amael_self_stance_persistent_buffs_clear_on_death(self):
        dead = self.after(
            (1.0, wire.OP_APPLY_BUFF_COMPACT, grant(1, 1365)),
            (1.0, wire.OP_APPLY_BUFF_COMPACT, grant(2, 1372)),
            (1.0, wire.OP_APPLY_BUFF_EXTENDED, grant(3, 1371)),
            (2.0, wire.OP_ACTOR_DEATH, struct.pack(">II", HERO, ENEMY)),
        )
        self.assertEqual([b.definition for b in dead.persistent_buffs], [1371])

    def test_viola_f2c0_note_stances_clear_on_death_while_passive_survives(self):
        # Self-applied combat stances must be driven directly from NATIVE_BUFF_FLAGS
        # (f2c=0 & f24=1 on compact grants) with no hardcoded stance whitelist.
        self.assertFalse(hasattr(oracle, "DEATH_CLEAR_SELF_STANCE_DEFS"))
        stance_defs = (1298, 1299, 1308, 1309, 1310, 1311, 1365, 1372, 1049, 742, 379, 579, 580)
        for defn in stance_defs:
            self.assertFalse(
                oracle.buff_native_survives_death(defn),
                f"self stance {defn} must have native f2c=0",
            )
            self.assertTrue(
                oracle.buff_client_expires_on_timeout(defn),
                f"self stance {defn} must have native f24=1",
            )
        dead = self.after(
            (1.0, wire.OP_APPLY_BUFF_COMPACT, grant(1, 1298)),
            (1.0, wire.OP_APPLY_BUFF_COMPACT, grant(2, 1299)),
            (1.0, wire.OP_APPLY_BUFF_COMPACT, grant(3, 1308)),
            (1.0, wire.OP_APPLY_BUFF_COMPACT, grant(4, 1309)),
            (1.0, wire.OP_APPLY_BUFF_COMPACT, grant(5, 1310)),
            (1.0, wire.OP_APPLY_BUFF_COMPACT, grant(6, 1311)),
            (1.0, wire.OP_APPLY_BUFF_EXTENDED, grant(7, 1301)),
            (1.0, wire.OP_APPLY_BUFF_COMPACT, grant(8, 1049)),  # YlvaACharged
            (1.0, wire.OP_APPLY_BUFF_COMPACT, grant(9, 742)),   # LanceGuardOverdrive
            (1.0, wire.OP_APPLY_BUFF_EXTENDED, grant(10, 1263)),  # IshtarOnDeath passive
            (1.0, wire.OP_APPLY_BUFF_COMPACT, grant(11, 411)),  # Bloodsong (f24=0)
            (2.0, wire.OP_ACTOR_DEATH, struct.pack(">II", HERO, ENEMY)),
        )
        self.assertEqual([b.definition for b in dead.persistent_buffs], [1301, 1263, 411])

    def test_buff_timeout_vs_cancel_and_timed_death_survival_flags(self):
        # Withdraw (25) and f24=0 (174) survive TimeoutBuff (0x0446); Stunned (21, f24=1) expires.
        apply = wire.OP_APPLY_BUFF_COMPACT
        model = model_of(
            (0.0, wire.OP_HERO_SPAWN, hero_spawn()),
            (1.0, apply, grant(10, oracle.WITHDRAW_BUFF_DEF, duration=HALF_FIVE)),
            (1.0, apply, grant(11, 174, duration=HALF_FIVE)),
            (1.0, apply, grant(12, 21, duration=HALF_FIVE)),
            (1.0, apply, grant(13, 21, duration=HALF_FIVE)),
            # Refresh instance 13 via 0x0441 before a stale 0x0446 arrives.
            (5.5, wire.OP_MOD_BUFF_DURATION, struct.pack(">IIf", HERO, 13, 4.0)),
            (5.8, wire.OP_TIMEOUT_BUFF, struct.pack(">II", HERO, 10)),
            (5.8, wire.OP_TIMEOUT_BUFF, struct.pack(">II", HERO, 11)),
            (5.8, wire.OP_TIMEOUT_BUFF, struct.pack(">II", HERO, 12)),
            (5.8, wire.OP_TIMEOUT_BUFF, struct.pack(">II", HERO, 13)),
        )
        self.assertEqual({g.instance for g in model.heroes[HERO].timed_grants}, {10, 11, 13})
        # vgr_sample keeps Withdraw (25) past nominal expiry until explicit CancelBuff, while
        # non-Withdraw timed grants (174) expire once wire_time >= expires.
        self.assertEqual(oracle.vgr_sample(model, 5.9).actors[0].buff_defs, frozenset({21, 25, 174}))
        self.assertEqual(oracle.vgr_sample(model, 7.0).actors[0].buff_defs, frozenset({21, 25}))
        model.apply(7.5, wire.OP_CANCEL_BUFF, struct.pack(">II", HERO, 10))
        model.apply(7.5, wire.OP_CANCEL_BUFF, struct.pack(">II", HERO, 11))
        self.assertEqual({g.instance for g in model.heroes[HERO].timed_grants}, {13})
        # On death, timed grants with FLAG_SURVIVES_DEATH (61 Revealed, 70 BlitzGloballyVisible)
        # and self RebootCooldown (684) survive, while Stunned (21) is cleared.
        model.apply(8.0, apply, grant(14, 61, duration=HALF_FIVE, source=ENEMY))
        model.apply(8.0, apply, grant(15, 70, duration=HALF_FIVE, source=ENEMY))
        model.apply(8.0, apply, grant(16, oracle.REBOOT_COOLDOWN_DEF, duration=HALF_FIVE, source=HERO))
        model.apply(8.5, wire.OP_ACTOR_DEATH, struct.pack(">II", HERO, ENEMY))
        self.assertEqual({g.instance for g in model.heroes[HERO].timed_grants}, {14, 15, 16})

    def test_level_up_of_an_unlisted_hero_is_unknown(self):
        model = oracle.WireHeroModel({})
        model.apply(0.0, wire.OP_HERO_SPAWN, hero_spawn())
        model.apply(1.0, wire.OP_LEVEL_UP, struct.pack(">II", HERO, 1))
        self.assertIsNone(model.heroes[HERO].max_hp)

    def test_death_and_respawn(self):
        cleared = min(set(wire.BUFF_DEFS_CLEARED_BY_DEATH) - oracle.MAP_DEFS_KEPT_BY_DEATH)
        river = min(oracle.MAP_DEFS_KEPT_BY_DEATH)
        inventory = min(wire.DEATH_CLEAR_INVENTORY_DEFS)
        records = [
            (1.0, wire.OP_APPLY_BUFF_COMPACT, grant(1, cleared, source=ENEMY)),
            (1.0, wire.OP_APPLY_BUFF_COMPACT, grant(2, cleared)),
            (1.0, wire.OP_APPLY_BUFF_COMPACT, grant(3, river, source=0)),
            (1.0, wire.OP_APPLY_BUFF_COMPACT, grant(4, inventory)),
            (2.0, wire.OP_ACTOR_DEATH, struct.pack(">II", HERO, ENEMY)),
        ]
        dead = self.after(*records)
        self.assertEqual((dead.alive, dead.hp, dead.barrier), (False, 0, 0))
        self.assertEqual([buff.instance for buff in dead.persistent_buffs], [2, 3])
        back = self.after(*records, (9.0, wire.OP_ACTOR_RESPAWN, struct.pack(">I3f", HERO, 1, 2, 3)))
        self.assertEqual((back.alive, back.hp, back.energy, back.position), (True, 1000, 400, (1, 2, 3)))
        self.assertEqual(back.settled_at, 9.0)

    def test_movement_and_rest(self):
        moving = (1.0, wire.OP_MOVE_TO, struct.pack(">B2f", SLOT, 5, 5))
        self.assertIsNone(self.after(moving).settled_at)
        rested = self.after(moving, (2.0, wire.OP_STOP_ACTOR, placed(5, 0, 6)))
        self.assertEqual((rested.settled_at, rested.position), (2.0, (5, 0, 6)))

    def test_persistent_buff_lifecycle(self):
        apply = wire.OP_APPLY_BUFF_COMPACT
        self.assertEqual(len(self.after((1.0, apply, grant(1)), (1.0, apply, grant(1))).persistent_buffs), 1)
        self.assertEqual(self.after((1.0, apply, grant(1, duration=HALF_FIVE))).persistent_buffs, ())
        gold = oracle.AMBIENT_GOLD_STACKS_DEF
        stacked = self.after((1.0, apply, grant(1, gold)), (2.0, apply, grant(2, gold)))
        self.assertEqual([buff.instance for buff in stacked.persistent_buffs], [1])
        for op, tail in (
            (wire.OP_CANCEL_BUFF, b""), (wire.OP_TIMEOUT_BUFF, b""),
            (wire.OP_MOD_BUFF_DURATION, struct.pack(">f", 2.0)),
        ):
            with self.subTest(hex(op)):
                ended = self.after((1.0, apply, grant(1)), (2.0, op, struct.pack(">II", HERO, 1) + tail))
                self.assertEqual(ended.persistent_buffs, ())

    def test_lower_stack_limit_truncates_to_16_bits_and_caps_later_writes(self):
        def stacks(count, *tail):
            return struct.pack(">III", HERO, 1, count) + bytes(tail)

        extended = grant(1) + struct.pack(">H4I", 8, 0, 0, 0, 0)
        model = model_of(
            (0.0, wire.OP_HERO_SPAWN, hero_spawn()), (1.0, wire.OP_APPLY_BUFF_EXTENDED, extended),
        )
        self.assertEqual(model.buff_stacks[HERO, 1], (8, None))
        for op, body, expected in (
            (oracle.OP_MODIFY_BUFF_MAX_STACKS, stacks(10), (8, 10)),
            (oracle.OP_MODIFY_BUFF_MAX_STACKS, stacks(0x10003), (3, 3)),
            (oracle.OP_MODIFY_BUFF_STACK, stacks(7), (3, 3)),
            (oracle.OP_MODIFY_BUFF_STACK, stacks(1), (1, 3)),
            # Native 0x82d760 -> 0xc048bc hardcodes set_mode=1; trailing 0x0000 is transport padding.
            (oracle.OP_MODIFY_BUFF_STACK, stacks(2, 0, 0), (2, 3)),
            (oracle.OP_MODIFY_BUFF_STACK, stacks(9, 0, 0), (3, 3)),
        ):
            model.apply(2.0, op, body)
            self.assertEqual(model.buff_stacks[HERO, 1], expected)
        self.assertEqual(len(model.heroes[HERO].persistent_buffs), 1)

    def test_zero_stack_termination_uses_native_f2e_flag(self):
        # Native 0xc67218 ends definitions with f2e=1 (e.g. Caine ammo 1203/1204,
        # Stunned 22, Skye target lock 602) when stacks drop to zero via 0x0442,
        # 0x0443, or 0x0447, while definitions with f2e=0 (e.g. Amael meter 1371,
        # Baptiste souls 935, AmbientGold 45, Glaive Bloodsong 411) persist at 0.
        for definition in (22, 602, 1203, 1204):
            with self.subTest(ends=definition):
                self.assertTrue(oracle.buff_ends_on_zero_stacks(definition))
                extended = grant(1, definition) + struct.pack(">H4I", 4, 0, 0, 0, 0)
                after_cap = self.after(
                    (1.0, wire.OP_APPLY_BUFF_EXTENDED, extended),
                    (2.0, oracle.OP_MODIFY_BUFF_MAX_STACKS, struct.pack(">III", HERO, 1, 0)),
                )
                self.assertEqual(after_cap.persistent_buffs, ())

                after_set = self.after(
                    (1.0, wire.OP_APPLY_BUFF_EXTENDED, extended),
                    (2.0, oracle.OP_MODIFY_BUFF_STACK, struct.pack(">III", HERO, 1, 0)),
                )
                self.assertEqual(after_set.persistent_buffs, ())

                # Padded 14-byte live/ARAL wire frames (`00 00` transport padding) also set 0.
                after_padded_set = self.after(
                    (1.0, wire.OP_APPLY_BUFF_EXTENDED, extended),
                    (2.0, oracle.OP_MODIFY_BUFF_STACK, struct.pack(">III2x", HERO, 1, 0)),
                )
                self.assertEqual(after_padded_set.persistent_buffs, ())

                after_dec = self.after(
                    (1.0, wire.OP_APPLY_BUFF_EXTENDED, extended),
                    (2.0, oracle.OP_DECREMENT_BUFF_STACK, struct.pack(">III", HERO, 1, 4)),
                )
                self.assertEqual(after_dec.persistent_buffs, ())

        # 0xc67c30 skips 0xc67218 when stacks are already <= limit (0 <= 0).
        zero_extended = grant(1, 22) + struct.pack(">H4I", 0, 0, 0, 0, 0)
        still_zero = self.after(
            (1.0, wire.OP_APPLY_BUFF_EXTENDED, zero_extended),
            (2.0, oracle.OP_MODIFY_BUFF_MAX_STACKS, struct.pack(">III", HERO, 1, 0)),
        )
        self.assertEqual([b.instance for b in still_zero.persistent_buffs], [1])

        for definition in (45, 411, 935, 1371):
            with self.subTest(persists=definition):
                self.assertFalse(oracle.buff_ends_on_zero_stacks(definition))
                extended = grant(1, definition) + struct.pack(">H4I", 4, 0, 0, 0, 0)
                for op, payload in (
                    (oracle.OP_MODIFY_BUFF_MAX_STACKS, struct.pack(">III", HERO, 1, 0)),
                    (oracle.OP_MODIFY_BUFF_STACK, struct.pack(">III", HERO, 1, 0)),
                    (oracle.OP_DECREMENT_BUFF_STACK, struct.pack(">III", HERO, 1, 4)),
                ):
                    model = model_of(
                        (0.0, wire.OP_HERO_SPAWN, hero_spawn()),
                        (1.0, wire.OP_APPLY_BUFF_EXTENDED, extended),
                        (2.0, op, payload),
                    )
                    self.assertEqual([b.instance for b in model.heroes[HERO].persistent_buffs], [1])
                    self.assertEqual(model.buff_stacks[HERO, 1].count, 0)

        # Unlisted extensions outside the native table do not auto-terminate.
        self.assertFalse(oracle.buff_ends_on_zero_stacks(UNLISTED_DEFINITION))

    def test_dying_or_dead_hero_ignores_face_dir(self):
        def face(x):
            return struct.pack(">I3f", HERO, x, 0.0, 0.0)

        model = model_of((0.0, wire.OP_HERO_SPAWN, hero_spawn()), (1.0, wire.OP_FACE_DIR, face(1.0)))
        self.assertEqual(model.heroes[HERO].facing, (1, 0, 0))
        for op, body in (
            (wire.OP_ACTOR_DEATH, struct.pack(">II", HERO, ENEMY)),
            (wire.OP_ACTOR_DEAD, struct.pack(">I", HERO)),
        ):
            model.apply(2.0, op, body)
            model.apply(2.0, wire.OP_FACE_DIR, face(2.0))
            self.assertFalse(model.heroes[HERO].alive)
            self.assertEqual(model.heroes[HERO].facing, (1, 0, 0))

    def test_unequip_clears_a_talent_and_invalidate_only_disables_it(self):
        actor = struct.pack(">I", HERO)
        equip = (1.0, oracle.OP_EQUIP_TALENT, actor + bytes((1, 4)))
        buff = (1.0, wire.OP_APPLY_BUFF_COMPACT, grant(1))
        unequip = (2.0, oracle.OP_UNEQUIP_TALENT, actor)
        invalidate = (2.0, oracle.OP_INVALIDATE_TALENT, actor)
        none = (3.0, oracle.OP_EQUIP_TALENT, actor + bytes((oracle.NO_TALENT, 0)))
        for records, expected in (
            ((equip,), (1, 4, True)),
            ((equip, invalidate), (1, 4, False)),
            ((equip, invalidate, equip), (1, 4, True)),
            ((equip, unequip), None),
            ((equip, unequip, invalidate), None),
            ((equip, none), None),
        ):
            hero = self.after(buff, *records)
            self.assertEqual(hero.talent, expected)
            self.assertEqual(len(hero.persistent_buffs), 1)

    def test_truncated_record_is_an_error(self):
        with self.assertRaisesRegex(ValueError, "0x041D"):
            self.after((1.0, wire.OP_MOD_RES, b"\0\0"))


class AlignmentTests(unittest.TestCase):
    def test_consensus_beats_an_unrelated_respawn(self):
        client = trace_of(
            anchor(2.0), anchor(2.1, ENEMY), anchor(50.0, op=wire.OP_ACTOR_RESPAWN)
        ).anchors
        server = [
            oracle.ServerAnchor(wire.OP_HERO_SPAWN, HERO, 0.0),
            oracle.ServerAnchor(wire.OP_HERO_SPAWN, ENEMY, 0.1),
            oracle.ServerAnchor(wire.OP_ACTOR_RESPAWN, HERO, 20.0),
            oracle.ServerAnchor(wire.OP_ACTOR_RESPAWN, HERO, 48.0),
        ]
        alignment = oracle.align_clocks(client, server)
        self.assertEqual(alignment.matched_anchors, 3)
        self.assertAlmostEqual(alignment.to_server(client_ms(12.0)), 10.0, places=3)

    def test_nothing_in_common(self):
        server = [oracle.ServerAnchor(wire.OP_HERO_SPAWN, 9999, 0.0)]
        self.assertIsNone(oracle.align_clocks(trace_of(anchor(0.0)).anchors, server))


class ComparisonTests(unittest.TestCase):
    RECORDS = (
        (0.0, wire.OP_HERO_SPAWN, hero_spawn()),
        (0.0, wire.OP_APPLY_BUFF_COMPACT, grant(PERSISTENT_BUFF)),
        (0.0, wire.OP_APPLY_BUFF_COMPACT, grant(TIMED_BUFF, duration=HALF_FIVE)),
        (10.0, wire.OP_MOD_RES, resource(1.0, oracle.ResourceIndex.GOLD)),
    )

    def report(self, at=1.0, records=RECORDS, **changes):
        changes.setdefault("active_buffs", [PERSISTENT_BUFF, TIMED_BUFF])
        trace = trace_of(anchor(0.0), snapshot(at, client_row(**changes)))
        return oracle.build_report(trace, model_of(*records))

    def fields(self, report):
        return {mismatch.field for mismatch in report.mismatches}

    def test_equal_state_passes_with_every_field_checked(self):
        report = self.report()
        self.assertEqual(report.failures(), [])
        self.assertEqual(set(report.checked), set(ComparedField))

    def test_differences_within_tolerance_pass(self):
        self.assertTrue(self.report(
            hp=801.0, max_hp=999.0, energy=299.0, max_energy=401.0,
            barrier=0.5, fortified=0.5, pos=[10.5, 1.09, 19.5],
        ).passed)

    def test_each_field_is_reported_beyond_its_tolerance(self):
        for changes, expected in (
            ({"hp": 801.1}, ComparedField.HP),
            ({"max_hp": 998.9}, ComparedField.MAX_HP),
            ({"energy": 298.9}, ComparedField.ENERGY),
            ({"max_energy": 401.1}, ComparedField.MAX_ENERGY),
            ({"barrier": 0.6}, ComparedField.BARRIER),
            ({"fortified": 0.6}, ComparedField.FORTIFIED),
            ({"pos": [10.6, 1.0, 20.0]}, ComparedField.POS_X),
            ({"pos": [10.0, 1.2, 20.0]}, ComparedField.POS_Y),
            ({"pos": [10.0, 1.0, 20.6]}, ComparedField.POS_Z),
            ({"active_buffs": []}, ComparedField.BUFFS),
            ({"active_buffs": [PERSISTENT_BUFF, 9999]}, ComparedField.BUFFS),
            ({"hp": None}, ComparedField.HP),
            ({"pos": [None, 1.0, 20.0]}, ComparedField.POS_X),
        ):
            with self.subTest(changes):
                report = self.report(**changes)
                self.assertEqual(self.fields(report), {expected})
                self.assertFalse(report.passed)

    def test_timed_buffs_may_expire_at_either_time(self):
        self.assertTrue(self.report(active_buffs=[PERSISTENT_BUFF]).passed)

    def test_truncated_buff_list_is_not_judged(self):
        report = self.report(active_buffs=[], buffs_truncated=True)
        self.assertEqual(report.mismatches, [])
        self.assertIn("persistent_buffs was never compared", report.failures())

    def test_moving_hero_position_is_not_judged(self):
        moving = self.RECORDS + ((0.5, wire.OP_MOVE_TO, struct.pack(">B2f", SLOT, 90, 90)),)
        report = self.report(records=sorted(moving, key=lambda r: r[0]), pos=[50.0, 1.0, 50.0])
        self.assertEqual(report.mismatches, [])
        self.assertEqual(report.unverified[ComparedField.POS_X], 1)

    def test_state_around_a_change_is_accepted_whole_or_not_at_all(self):
        change = (1.0, wire.OP_HEALTH_IMPACT, impact(-100.0))
        energy = (1.0, wire.OP_MOD_RES, resource(-50.0, oracle.ResourceIndex.ENERGY))
        records = self.RECORDS[:3] + (change, energy, self.RECORDS[3])
        self.assertTrue(self.report(at=1.05, records=records).passed)
        self.assertTrue(self.report(at=0.95, records=records, hp=700.0, energy=250.0).passed)
        self.assertFalse(self.report(at=1.05, records=records, hp=800.0, energy=250.0).passed)
        self.assertEqual(self.fields(self.report(at=1.5, records=records, energy=250.0)), {ComparedField.HP})

    def test_dead_hero_must_be_dead_in_the_client(self):
        records = self.RECORDS[:3] + (
            (1.0, wire.OP_ACTOR_DEATH, struct.pack(">II", HERO, ENEMY)), self.RECORDS[3])
        self.assertEqual(self.fields(self.report(at=2.0, records=records, hp=0.0)), set())
        self.assertEqual(self.fields(self.report(at=2.0, records=records)), {ComparedField.HP})

    def test_a_comparison_of_nothing_fails(self):
        self.assertIn("no snapshot overlaps", self.report(at=500.0).failures()[0])
        unaligned = oracle.build_report(trace_of(snapshot(0.0, client_row())), model_of(*self.RECORDS))
        self.assertIn("cannot align clocks", unaligned.failures()[0])
        other = oracle.build_report(
            trace_of(anchor(0.0), snapshot(1.0, client_row(actor_id=9))), model_of(*self.RECORDS))
        self.assertFalse(other.passed)
        self.assertEqual(other.absent_actors[HERO], 1)


class CommandLineTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)

    def write(self, name, *rows):
        path = self.folder / name
        path.write_text("".join(json.dumps(row) + "\n" for row in rows), encoding="utf-8")
        return str(path)

    def run_main(self, *argv):
        with redirect_stdout(io.StringIO()) as out, redirect_stderr(io.StringIO()) as err:
            code = oracle.main(argv)
        return code, out.getvalue() + err.getvalue()

    def state(self, at=0.2, **changes):
        fixture = Path(__file__).parent / "fixtures" / "oracle_state.jsonl"
        row = json.loads(fixture.read_text(encoding="utf-8"))
        row.update(time_s=at, tick=round(at * 20))
        row["actors"][0].update(changes)
        return row

    def compare(self, server, client, *options):
        path = self.folder / "reports" / "diff.json"
        code, text = self.run_main(
            "--compare-snapshots", "--server-state-jsonl", self.write("server.jsonl", *server),
            "--client-state-jsonl", self.write("client.jsonl", *client), "--report-json", str(path),
            *options,
        )
        self.assertIn("aligned", text)
        return code, json.loads(path.read_text(encoding="utf-8"))

    def test_snapshot_exact_match_and_report(self):
        code, report = self.compare([self.state()], [self.state(buff_defs=[60000, 174, 174])], "--strict")
        self.assertEqual((code, report["passed"], report["compared_actors"]), (0, True, 1))
        fields = report["actors"][str(HERO)]["fields"]
        self.assertEqual(
            set(fields),
            {"hp", "max_hp", "energy", "max_energy", "barrier", "fortified", "pos", "level", "buff_defs"},
        )
        self.assertTrue(all(f["max_drift"] == 0 and f["checked"] == 1 for f in fields.values()))

    def test_snapshot_tolerance_is_inclusive_and_configurable(self):
        close = self.state(0.35, hp=801, max_hp=999, energy=299, max_energy=401,
                           barrier=10.5, fortified=14.5, z=20.5)
        code, report = self.compare([self.state()], [close], "--strict")
        self.assertEqual((code, report["violations"]), (0, 0))
        far = self.state(hp=803, max_hp=1004, energy=305, max_energy=406, barrier=12, fortified=18,
                         x=13, z=24, level=2, buff_defs=[174])
        code, report = self.compare([self.state()], [far], "--strict", "--hp-tolerance", "3",
                                    "--max-hp-tolerance", "4", "--energy-tolerance", "5",
                                    "--max-energy-tolerance", "6", "--barrier-tolerance", "2",
                                    "--fortified-tolerance", "3", "--pos-tolerance", "5",
                                    "--level-tolerance", "1", "--buff-defs-tolerance", "1")
        self.assertEqual((code, report["violations"]), (0, 0))
        # Exceeding shield tolerances reports barrier and fortified violations.
        code, report = self.compare([self.state()], [self.state(barrier=12, fortified=18)], "--strict")
        self.assertEqual((code, report["violations_by_field"]), (1, {"barrier": 1, "fortified": 1}))

    def test_snapshot_peaks_and_strict_exit(self):
        server = [self.state(), self.state(0.4)]
        client = [self.state(hp=780, buff_defs=[174, 99]), self.state(0.4, hp=790, x=13, z=24)]
        for options, expected in (([], 0), (["--strict"], 1)):
            code, report = self.compare(server, client, *options)
            self.assertEqual((code, report["passed"], report["violations"]), (expected, False, 4))
            self.assertEqual(report["violations_by_field"], {"hp": 2, "pos": 1, "buff_defs": 1})
            fields = report["actors"][str(HERO)]["fields"]
            self.assertEqual((fields["hp"]["max_drift"], fields["hp"]["violations"]), (20, 2))
            self.assertEqual(fields["hp"]["peak"]["tick"], 4)
            self.assertEqual(fields["pos"]["max_drift"], 5)
            self.assertEqual(fields["pos"]["peak"]["time_s"], 0.4)
            self.assertEqual(fields["buff_defs"]["max_drift"], 2)
            self.assertEqual(fields["buff_defs"]["peak"]["client"], [99, 174])

    def test_snapshot_nearest_time_ignores_input_order_and_values(self):
        client = [self.state(0.31), self.state(0.15, hp=795)]
        code, report = self.compare([self.state()], client, "--strict")
        self.assertEqual(code, 1)
        self.assertEqual(report["actors"][str(HERO)]["fields"]["hp"]["max_drift"], 5)
        code, report = self.compare([self.state()], client, "--time-tolerance", "0.04", "--strict")
        self.assertEqual((code, report["unmatched_snapshots"], report["compared_actors"]), (1, 1, 0))

    def test_snapshot_missing_and_template_fallback_reserve_exact_ids(self):
        server = self.state()
        server["actors"].append(self.state(entity_id=ENEMY)["actors"][0])
        code, report = self.compare([server], [self.state(entity_id=ENEMY)], "--strict")
        self.assertEqual((code, report["missing_actors"], report["actors"][str(HERO)]["missing"]), (1, 1, 1))
        code, report = self.compare([server], [self.state(entity_id=9)], "--strict")
        self.assertEqual((code, report["missing_actors"]), (1, 2))
        code, report = self.compare([self.state()], [self.state(entity_id=9)], "--strict")
        self.assertEqual((code, report["actors"][str(HERO)]["matched"]), (0, 1))
        template_only = self.state()
        del template_only["actors"][0]["entity_id"]
        code, report = self.compare([self.state()], [template_only], "--strict")
        self.assertEqual((code, report["missing_actors"]), (0, 0))

    def test_snapshot_frida_anchor_positions_and_unknown_instances(self):
        trace = [anchor(12), snapshot(12.2, client_row(pos=[10, 999, 20], barrier=10.0, fortified=15.0, active_buffs=[77])),
                 snapshot(12.4, client_row(barrier=10.0, fortified=15.0, buff_defs=[174], active_buffs=[77]))]
        code, report = self.compare([self.state(), self.state(0.4)], trace, "--strict")
        fields = report["actors"][str(HERO)]["fields"]
        self.assertEqual((code, report["aligned_snapshots"], fields["pos"]["max_drift"]), (1, 2, 0))
        self.assertEqual(fields["buff_defs"]["unverified"], 1)
        self.assertEqual(fields["buff_defs"]["max_drift"], 1)

    def test_snapshot_vgr_skips_chunk_checkpoint_preamble(self):
        chunks = self.folder / "preamble_vgr"
        chunks.mkdir()
        (chunks / "00000000.vgr").write_bytes(
            record(0.0, wire.OP_HERO_SPAWN, hero_spawn(hp=800.0))
            + record(1.0, wire.OP_APPLY_BUFF_COMPACT, grant(101, 21))
            + record(2.0, wire.OP_CANCEL_BUFF, struct.pack(">II", HERO, 101))
        )
        # Chunk 1 opens with a seekable checkpoint preamble terminated by 0x0470
        # that restates hero state and buff handles never sent to a live client.
        (chunks / "00000001.vgr").write_bytes(
            record(10.0, wire.OP_HERO_SPAWN, hero_spawn(hp=5.0))
            + record(10.0, wire.OP_MOD_RES, resource(5.0, oracle.ResourceIndex.HP, set_mode=1))
            + record(10.0, wire.OP_APPLY_BUFF_COMPACT, grant(101, 21))
            + record(10.0, wire.OP_SCENE_LOADED_DISMISS, b"\x00")
            + record(10.0, wire.OP_MOD_RES, resource(1.0, oracle.ResourceIndex.GOLD))
        )
        model = oracle.load_vgr(chunks)
        hero = model.heroes[HERO]
        self.assertEqual((hero.hp, hero.gold), (800.0, 1.0))
        self.assertEqual(hero.persistent_buffs, ())

    def test_snapshot_vgr_holds_state_between_packets(self):
        path = self.write("server.jsonl", self.state(5, barrier=0.0, fortified=0.0, buff_defs=[UNLISTED_DEFINITION]))
        code, text = self.run_main("--compare-snapshots", "--server-state-jsonl", path,
                                   "--compare-vgr", self.vgr(), "--strict")
        self.assertEqual(code, 0, text)
        self.assertIn("buff_defs=0", text)

    def test_snapshot_vgr_uses_wire_precision_and_timed_grant_lifetimes(self):
        path = self.folder / "timed.vgr"
        path.write_bytes(
            record(0, wire.OP_HERO_SPAWN, hero_spawn(hp=1000))
            + record(0.2, wire.OP_HEALTH_IMPACT, impact(-200))
            + record(0.2, wire.OP_APPLY_BUFF_COMPACT, grant(77, 174, HALF_FIVE))
            + record(0.4, wire.OP_APPLY_BUFF_EXTENDED, grant(78, 55, HALF_FIVE))
            + record(1, wire.OP_CANCEL_BUFF, struct.pack(">II", HERO, 77))
            + record(2, wire.OP_MOD_BUFF_DURATION, struct.pack(">IIf", HERO, 78, 1.0))
            + record(3, wire.OP_MOD_RES, resource(1, oracle.ResourceIndex.GOLD))
        )
        server = self.write("server.jsonl", self.state(0.2, barrier=0.0, fortified=0.0, buff_defs=[174]),
                            self.state(0.4, barrier=0.0, fortified=0.0, buff_defs=[55, 174]),
                            self.state(1, barrier=0.0, fortified=0.0, buff_defs=[55]),
                            self.state(3, barrier=0.0, fortified=0.0, buff_defs=[]))
        code, text = self.run_main("--compare-snapshots", "--server-state-jsonl", server,
                                   "--compare-vgr", str(path), "--time-tolerance", "0", "--strict")
        self.assertEqual(code, 0, text)

    def test_snapshot_invalid_input_never_starts_client(self):
        server = self.write("server.jsonl", self.state())
        for rows in ([], [{"time_s": 0}], [self.state(hp=float("nan"))]):
            code, text = self.run_main("--compare-snapshots", "--server-state-jsonl", server,
                                       "--client-state-jsonl", self.write("bad.jsonl", *rows))
            self.assertEqual(code, 2, text)
            if rows:
                self.assertIn("bad.jsonl:1", text)

    def vgr(self):
        opening = hero_spawn(hp=1000.0)
        chunks = self.folder / "vgr"
        chunks.mkdir()
        (chunks / "00000000.vgr").write_bytes(
            record(0.0, wire.OP_HERO_SPAWN, opening)
            + record(0.0, wire.OP_APPLY_BUFF_COMPACT, grant(PERSISTENT_BUFF))
            + record(1.0, wire.OP_HEALTH_IMPACT, impact(-200.0)))
        # The second chunk restates the hero with values no client receives.
        (chunks / "00000001.vgr").write_bytes(
            record(10.0, wire.OP_HERO_SPAWN, hero_spawn(hp=5.0))
            + record(10.0, wire.OP_MOD_ATTR, attribute(9999.0, layer=0, set_mode=1))
            + record(20.0, wire.OP_MOD_RES, resource(1.0, oracle.ResourceIndex.GOLD)))
        return str(chunks)

    def test_vgr_comparison(self):
        vgr = self.vgr()
        good = [anchor(0.0)] + [snapshot(t, client_row(active_buffs=[PERSISTENT_BUFF])) for t in (5, 15)]
        trace = self.write("good.jsonl", *good)
        code, text = self.run_main("--trace", trace, "--compare-vgr", vgr)
        self.assertEqual(code, 0, text)
        self.assertIn("PASS", text)
        saved = json.loads(Path(trace).with_suffix(".report.json").read_text(encoding="utf-8"))
        self.assertEqual((saved["passed"], saved["compared_actors"]), (True, 2))

        bad = self.write("bad.jsonl", *good, snapshot(16, client_row(hp=5.0, active_buffs=[PERSISTENT_BUFF])))
        code, text = self.run_main("--trace", bad, "--compare-vgr", vgr)
        self.assertEqual(code, 1)
        self.assertIn("MISMATCH actor 1500 hp at 16.000s (tick): client 5.0, server 800.0", text)

    def test_server_log_comparison(self):
        trace = self.write("trace.jsonl", snapshot(1.0, client_row(active_buffs=[1, 2])))

        def state(at, **changes):
            return {"ts": client_ms(at), "actors": [client_row(**changes)]}

        known = {"persistent_buffs": [1], "timed_buffs": [2], "settled": True}
        same = self.write("same.jsonl", state(0.95, **known), state(1.95, **known))
        code, text = self.run_main("--trace", trace, "--compare-server-log", same)
        self.assertEqual(code, 0, text)

        minimal = self.write("minimal.jsonl", state(0.95, energy=9.0), state(1.95, energy=9.0))
        code, text = self.run_main("--trace", trace, "--compare-server-log", minimal)
        self.assertEqual(code, 1)
        self.assertIn("energy at", text)
        self.assertIn("pos_x: 0 checked, 1 unverified", text)

        far = self.write("far.jsonl", state(0.5), state(1.5))
        code, text = self.run_main("--trace", trace, "--compare-server-log", far)
        self.assertEqual(code, 1)
        self.assertIn("no snapshot overlaps", text)

    def test_unusable_input_exits_with_two(self):
        trace = self.write("trace.jsonl", snapshot(1.0, client_row()))
        empty = self.write("empty.jsonl")
        for argv in (
            ("--trace", str(self.folder / "missing.jsonl")),
            ("--trace", trace, "--compare-server-log", empty),
            ("--trace", trace, "--compare-vgr", str(self.folder / "missing")),
        ):
            with self.subTest(argv):
                self.assertEqual(self.run_main(*argv)[0], 2)

    def test_unsupported_client_is_never_started(self):
        client = self.folder / "Vainglory.exe"
        client.write_bytes(pe_image())
        started = []

        class Frida:
            spawn = attach = staticmethod(lambda *_args, **_kwargs: started.append(True))

        previous = sys.modules.get("frida")
        sys.modules["frida"] = Frida
        try:
            code, text = self.run_main("--client", str(client), "--out", str(self.folder / "run.jsonl"))
        finally:
            if previous is None:
                del sys.modules["frida"]
            else:
                sys.modules["frida"] = previous
        self.assertEqual((code, started), (2, []))
        self.assertIn("SHA-256", text)


# Just enough of Frida to run the agent against a synthetic 32-bit heap.
FAKE_FRIDA = r"""
const heap = new DataView(new ArrayBuffer(0x20000));
const BASE = 0x10000000, HEAP = 0x1000;
const hooks = new Map(), sent = [], ticks = [];
let thread = 1, entityCalls = 0;
let actors = [];
const at = (address) => {
  if (address < HEAP) throw new Error('access violation');
  return address === BASE + 0x01A6EE20 ? 0x1FFF0 : address - HEAP;
};
class Pointer {
  constructor(v) { this.v = v; }
  add(n) { return new Pointer(this.v + n); }
  sub(p) { return new Pointer(this.v - p.v); }
  isNull() { return this.v === 0; }
  toString() { return '0x' + this.v.toString(16); }
  readU8() { return heap.getUint8(at(this.v)); }
  readU32() { return heap.getUint32(at(this.v), true); }
  readPointer() { return new Pointer(this.readU32()); }
  readCString() { throw new Error('no RTTI'); }
  readByteArray(n) { const o = at(this.v); return heap.buffer.slice(o, o + n); }
  toUInt32() { return this.v >>> 0; }
  toInt32() { return this.v | 0; }
}
globalThis.ptr = (v) => new Pointer(v);
globalThis.Process = {
  arch: 'ia32', pointerSize: 4, getCurrentThreadId: () => thread,
  getModuleByName: () => ({ base: new Pointer(BASE), path: 'Vainglory.exe', size: 1 }),
};
globalThis.Memory = { alloc: () => new Pointer(0x9000) };
globalThis.Interceptor = { attach: (p, callbacks) => hooks.set(p.v - BASE, callbacks) };
globalThis.NativeFunction = function () {
  return (out) => {
    entityCalls += 1;
    actors.forEach((a, i) => heap.setUint32(at(out.v + i * 4), a, true));
    return actors.length;
  };
};
globalThis.send = (m) => sent.push(JSON.parse(JSON.stringify(m)));
globalThis.setInterval = (f) => { ticks.push(f); return 1; };
globalThis.clearInterval = () => {};
globalThis.rpc = {};
const u32 = (a, v) => heap.setUint32(at(a), v, true);
const f32 = (a, v) => heap.setFloat32(at(a), v, true);
function call(rva, args, retval, context) {
  const state = { context };
  const hook = hooks.get(rva);
  if (hook.onEnter) hook.onEnter.call(state, args);
  if (hook.onLeave) hook.onLeave.call(state, new Pointer(retval));
}
function wire(bytes, retval) {
  bytes.forEach((b, i) => heap.setUint8(at(0x8000 + i), b));
  call(0x000CFEC0, [new Pointer(0x8000), new Pointer(bytes.length)], retval);
}
"""

AGENT_SCENARIO = r"""
const ACTOR = 0x2000, STATS = 0x3000, BUFFS = 0x4000, BUFF = 0x5000, ACTION = 0x7000;
u32(ACTOR + 0x20, STATS); u32(ACTOR + 0x30, BUFFS); u32(ACTOR + 0x178, 1500);
[10, 1, 20].forEach((v, i) => f32(ACTOR + 0x168 + i * 4, v));
f32(STATS + 0x20, 900); f32(STATS + 0xD4, 100); f32(STATS + 0x188, 0.5); f32(STATS + 0x23C, 1);
f32(STATS + 0x20 + 8, 400); f32(STATS + 0x20 + 160, 7);
[640, 0, 250, 0, 30, 12, 555].forEach((v, i) => f32(STATS + 0x2F0 + i * 4, v));
u32(BUFFS + 0x14, BUFF); u32(BUFF + 0x220, 77); u32(BUFF + 0x260, BUFF + 0x400);
u32(BUFF + 0x620, 78); u32(BUFF + 0x660, BUFF); u32(BUFF + 0x210, 174);
u32(ACTION + 0x10, 1500);
actors = [ACTOR, 0x10];  // the second pointer is unreadable
rpc.exports.start(250);
const result = { hooks: [...hooks.keys()] };
const spawn = [0x03, 0xF3, 0, 0, 0, 244, 0, 0, 0, 0, 0, 0, 0x05, 0xDC, 0];
wire(spawn, 0x101);                      // no scene yet, and only AL is the result
ticks[0]();
result.callsFromTimer = entityCalls;     // the timer must not read the scene
wire([0x04, 0x1D], 1);
result.snapshotsWithoutScene = sent.filter((m) => m.type === 'snapshot').length;
heap.setUint32(0x1FFF0, 42, true);
ticks[0]();
wire([0x04, 0x1D], 0);                   // the next packet flushes the request (void return, AL=0)
wire([0xAB], 0x100);                     // < 2-byte truncated packet -> rx_error
thread = 2;
call(0x0054E970, [], 0, { ecx: new Pointer(ACTION) });
result.callsFromOtherThread = entityCalls;
thread = 1;
call(0x0054E970, [], 0, { ecx: new Pointer(ACTION) });
for (let i = 0; i < 5; i += 1) call(0x0054F210, [], 0, { ecx: new Pointer(ACTION) });
u32(ACTION, BASE + 0x100); heap.setUint8(at(ACTION + 0x0C), 1);
call(0x0052C240, [new Pointer(ACTION)], 0);
send(rpc.exports.counters());
result.sent = sent.slice();
u32(BUFF + 0x660, 0); // terminate the list, leaving two instances
function grantPacket(op, instance, definition) {
  // DispatchWireMessage returns void (EAX is clobbered, often 0).
  wire([4, op, 0, 0, 5, 220, 0, 0, 5, 220, 188, 0, 0, 0, 0, instance, 0, definition], 0);
}
grantPacket(0x3E, 77, 174);
result.partial = readActor(ptr(ACTOR));
grantPacket(0x3F, 78, 55);
result.complete = readActor(ptr(ACTOR));
console.log(JSON.stringify(result));
"""


@unittest.skipIf(shutil.which("node") is None, "Node.js is not installed")
class AgentTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        agent = oracle.AGENT_PATH.read_text(encoding="utf-8").replace("'use strict';", "", 1)
        run = subprocess.run(
            ["node", "-"], input=FAKE_FRIDA + agent + AGENT_SCENARIO,
            capture_output=True, text=True, encoding="utf-8", timeout=60,
        )
        if run.returncode:
            raise AssertionError(run.stderr)
        cls.result = json.loads(run.stdout)
        cls.trace = trace_of(*cls.result["sent"])
        cls.snapshots = [m for m in cls.result["sent"] if m["type"] == "snapshot"]

    def test_every_function_hook_is_installed(self):
        called = {ClientRva.FindActor, ClientRva.GetEntitiesByType, ClientRva.ActorTypeId}
        self.assertEqual(set(self.result["hooks"]), {int(rva) for rva in ClientRva if rva not in called})

    def test_scene_is_read_only_on_the_game_thread(self):
        self.assertEqual(self.result["callsFromTimer"], 0)
        self.assertEqual(self.result["snapshotsWithoutScene"], 0)
        self.assertEqual(self.result["callsFromOtherThread"], 1)

    def test_only_truncated_frames_are_decode_errors(self):
        self.assertEqual(len(self.trace.rx_errors), 1)
        error = self.trace.rx_errors[0]
        self.assertEqual((error.opcode, error.length, error.hex_head), (None, 1, "ab"))

    def test_anchor_names_the_spawned_actor(self):
        self.assertEqual([(a.opcode, a.actor_id) for a in self.trace.anchors], [(0x03F3, HERO)])

    def test_actor_fields_are_read_from_client_memory(self):
        row = self.snapshots[0]
        self.assertEqual((row["trigger"], row["read_faults"]), ("tick", 1))
        actor = self.trace.snapshots[0].actors[0]
        self.assertEqual((actor.actor_id, actor.pos), (HERO, (10, 1, 20)))
        # (amp + 1) * (base + flat * (pct + 1))
        self.assertEqual((actor.hp, actor.max_hp), (640, 1.5 * (900 + 100 * 2)))
        self.assertEqual((actor.energy, actor.max_energy, actor.level), (250, 400, 7))
        self.assertEqual((actor.barrier, actor.fortified, actor.gold), (30, 12, 555))

    def test_cyclic_buff_list_ends_and_is_marked(self):
        actor = self.trace.snapshots[0].actors[0]
        self.assertEqual((actor.active_buffs, actor.buffs_truncated), ({77, 78}, True))
        diagnostic = [m for m in self.result["sent"] if m["type"] == "buff_diagnostic"]
        self.assertEqual([m["definition_offsets"] for m in diagnostic], [[0x210]])

    def test_definitions_require_accepted_grants_for_every_live_instance(self):
        self.assertNotIn("buff_defs", self.snapshots[0]["actors"][0])
        self.assertNotIn("buff_defs", self.result["partial"])
        actor = oracle.ClientActor.from_row(self.result["complete"])
        self.assertEqual(actor.template_id, TEMPLATE)
        self.assertEqual(actor.active_buffs, {77, 78})
        self.assertEqual(actor.buff_defs, {55, 174})

    def test_triggers_are_immediate_or_rate_limited(self):
        self.assertEqual(
            [s["trigger"] for s in self.snapshots], ["tick", "impact_health", "modify_resource"]
        )
        self.assertEqual(self.snapshots[1]["trigger_actor_id"], HERO)

    def test_counters(self):
        counters = self.result["sent"][-1]
        self.assertEqual((counters["rx_total"], counters["rx_errors"]), (4, 1))
        self.assertEqual(self.trace.opcode_counts, {0x03F3: 1, 0x041D: 2})
        self.assertEqual(counters["action_counts"], {"vtable_rva_0x100": 1})

    def test_align_clocks_prefers_post_load_runtime_anchors_over_hero_spawn(self):
        client = [
            oracle.ClientAnchor(0x03F3, HERO, client_ms(0.0)),
            oracle.ClientAnchor(0x0434, HERO, client_ms(46.88)),
            oracle.ClientAnchor(0x0432, HERO, client_ms(47.73)),
        ]
        server = [
            oracle.ServerAnchor(0x03F3, HERO, 0.0),
            oracle.ServerAnchor(0x0434, HERO, 43.00),
            oracle.ServerAnchor(0x0432, HERO, 43.85),
        ]
        aligned = oracle.align_clocks(client, server)
        self.assertIsNotNone(aligned)
        self.assertAlmostEqual(aligned.to_server(client_ms(46.88)), 43.00, places=2)
        self.assertAlmostEqual(aligned.to_server(client_ms(47.73)), 43.85, places=2)


if __name__ == "__main__":
    unittest.main()
