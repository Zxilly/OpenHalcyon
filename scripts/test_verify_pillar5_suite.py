#!/usr/bin/env python3
"""Unit tests for the Pillar #5 multi-match VGR verification suite runner."""

from __future__ import annotations

from contextlib import redirect_stderr, redirect_stdout
import io
import json
from pathlib import Path
import struct
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import frida_client_oracle as oracle  # noqa: E402
import verify_pillar5_suite as suite  # noqa: E402
import verify_wire_contract as wire  # noqa: E402
from frida_client_oracle import HeroSpawnOffset  # noqa: E402

HERO_ID = 1500
HERO_TEMPLATE = 244  # Adagio


def make_hero_spawn(
    *,
    actor: int = HERO_ID,
    template: int = HERO_TEMPLATE,
    hp: float = 800.0,
    max_hp: float = 1000.0,
    energy: float = 300.0,
    max_energy: float = 400.0,
    x: float = 10.0,
    y: float = 0.0,
    z: float = 20.0,
    level: float = 1.0,
    team: int = 1,
) -> bytes:
    body = bytearray(746)
    struct.pack_into(">I", body, HeroSpawnOffset.TEMPLATE, template)
    struct.pack_into(">I", body, HeroSpawnOffset.ACTOR, actor)
    struct.pack_into(">I", body, HeroSpawnOffset.TEAM, team)
    struct.pack_into(">3f", body, HeroSpawnOffset.POSITION, x, y, z)
    struct.pack_into(">4f", body, HeroSpawnOffset.HP, hp, max_hp, 0.0, 0.0)
    struct.pack_into(">2f", body, HeroSpawnOffset.ENERGY, energy, max_energy)
    struct.pack_into(">f", body, HeroSpawnOffset.LEVEL, level)
    body[HeroSpawnOffset.SLOT] = 0
    return bytes(body)


def make_vgr_record(at: float, opcode: int, body: bytes) -> bytes:
    return wire.VGR_HEADER.pack(at, len(body) + 2, opcode) + body


def make_oracle_line(
    *,
    tick: int,
    time_s: float,
    hp: float = 800.0,
    max_hp: float = 1000.0,
    energy: float = 300.0,
    max_energy: float = 400.0,
    x: float = 10.0,
    z: float = 20.0,
    level: int = 1,
) -> str:
    row = {
        "tick": tick,
        "time_s": time_s,
        "actors": [
            {
                "entity_id": HERO_ID,
                "template_id": HERO_TEMPLATE,
                "x": x,
                "z": z,
                "hp": hp,
                "max_hp": max_hp,
                "energy": energy,
                "max_energy": max_energy,
                "barrier": 0.0,
                "fortified": 0.0,
                "level": level,
                "gold": 500,
                "alive": True,
                "buff_defs": [],
            }
        ],
    }
    return json.dumps(row, separators=(",", ":"))


def write_manifest_match(
    root: Path,
    room_id: str,
    *,
    queue: str = "blitz_bots_solo",
    heroes: tuple[str, ...] = ("Adagio",),
    vgr_bytes: bytes,
    write_live_vgr: bool = False,
) -> Path:
    room_dir = root / room_id
    seat_dir = room_dir / "seat-0-gen1"
    seat_dir.mkdir(parents=True, exist_ok=True)
    chunk_name = "00000000.vgr"
    (seat_dir / chunk_name).write_bytes(vgr_bytes)
    manifest = {
        "queue": queue,
        "participants": [{"slot": i, "hero": hero, "bot": True} for i, hero in enumerate(heroes)],
        "chunks": [{"index": 0, "file_name": chunk_name, "complete": True}],
    }
    (room_dir / "replay_manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
    # Also write a health-witness.jsonl to verify it is never mistaken for an oracle dump.
    (room_dir / "health-witness.jsonl").write_text('{"tick":0,"actors":[]}\n', encoding="utf-8")
    if write_live_vgr:
        (room_dir / "live.vgr").write_bytes(vgr_bytes)
        outcome_dir = room_dir / "outcome-seats"
        outcome_dir.mkdir(exist_ok=True)
        (outcome_dir / "1501.vgr").write_bytes(vgr_bytes)
    return room_dir


def sample_vgr_bytes() -> bytes:
    return (
        make_vgr_record(0.0, wire.OP_HERO_SPAWN, make_hero_spawn(hp=800.0))
        + make_vgr_record(
            1.0,
            wire.OP_MOD_RES,
            struct.pack(">IfBBBB", HERO_ID, -50.0, oracle.ResourceIndex.HP, 0, 0, 0),
        )
    )


def sample_oracle_lines(*, drift_hp: float = 0.0, extra_unmatched_time: float | None = None) -> str:
    lines = [
        make_oracle_line(tick=0, time_s=0.0, hp=800.0),
        make_oracle_line(tick=20, time_s=1.0, hp=750.0 + drift_hp),
    ]
    if extra_unmatched_time is not None:
        lines.append(make_oracle_line(tick=round(extra_unmatched_time * 20), time_s=extra_unmatched_time, hp=750.0))
    return "\n".join(lines) + "\n"


class DiscoveryTests(unittest.TestCase):
    def test_discovers_blitz_campaign_in_campaign_order_and_ignores_health_witness(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            blitz = root / "blitz"
            oracle_dir = root / "oracle"
            oracle_dir.mkdir()
            room_a = "bbbbbbbb-0000-0000-0000-000000000002"
            room_b = "aaaaaaaa-0000-0000-0000-000000000001"
            write_manifest_match(blitz, room_a, heroes=("Adagio", "Ringo"), vgr_bytes=sample_vgr_bytes())
            write_manifest_match(blitz, room_b, heroes=("Alpha", "Lance"), vgr_bytes=sample_vgr_bytes())
            (blitz / "campaign.json").write_text(
                json.dumps({"matches": [{"outcome": {"room": room_a}}, {"outcome": {"room": room_b}}]}),
                encoding="utf-8",
            )
            (oracle_dir / f"{room_a}.jsonl").write_text(sample_oracle_lines(), encoding="utf-8")
            (oracle_dir / f"{room_b}.jsonl").write_text(sample_oracle_lines(), encoding="utf-8")
            # Unrelated oracle file in shared oracle_dir should not be pulled in.
            (oracle_dir / "cccccccc-0000-0000-0000-000000000003.jsonl").write_text(
                sample_oracle_lines(), encoding="utf-8"
            )

            discovered = suite.discover_match_pairs([blitz], [oracle_dir])
            self.assertEqual([m.match_id for m in discovered], [room_a, room_b])
            self.assertEqual(discovered[0].mode, "blitz_bots_solo")
            self.assertEqual(discovered[0].heroes, ("Adagio", "Ringo"))
            self.assertEqual(discovered[0].oracle_path, oracle_dir / f"{room_a}.jsonl")
            self.assertEqual(discovered[1].oracle_path, oracle_dir / f"{room_b}.jsonl")

    def test_discovers_aral_and_nested_rise_dirs_and_respects_prefer_live_vgr(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            aral = root / "aral"
            rise = root / "rise"
            oracle_dir = root / "oracle"
            oracle_dir.mkdir()
            aral_room = "ff8a37e1-0000-0000-0000-0000ff8a37e1"
            rise_room = "11111111-0000-0000-0000-000000000001"
            write_manifest_match(
                aral,
                aral_room,
                queue="casual_aral",
                heroes=("Idris", "Alpha"),
                vgr_bytes=sample_vgr_bytes(),
                write_live_vgr=True,
            )
            write_manifest_match(
                rise / "medium",
                rise_room,
                queue="5v5_bots_solo",
                heroes=("Ardan", "Varya"),
                vgr_bytes=sample_vgr_bytes(),
            )
            (oracle_dir / f"{aral_room}.jsonl").write_text(sample_oracle_lines(), encoding="utf-8")
            (oracle_dir / f"{rise_room}.jsonl").write_text(sample_oracle_lines(), encoding="utf-8")

            default_pairs = suite.discover_match_pairs([aral, rise], [oracle_dir])
            self.assertEqual([m.match_id for m in default_pairs], [aral_room, rise_room])
            self.assertEqual(default_pairs[0].vgr_path, aral / aral_room)
            self.assertEqual(default_pairs[1].mode, "5v5_bots_solo")

            live_pairs = suite.discover_match_pairs([aral], [oracle_dir], prefer_live_vgr=True)
            self.assertEqual(live_pairs[0].vgr_path, aral / aral_room / "live.vgr")

    def test_discovers_flat_vgr_jsonl_pairs(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / "match_one.vgr").write_bytes(sample_vgr_bytes())
            (root / "match_one.jsonl").write_text(sample_oracle_lines(), encoding="utf-8")
            (root / "header.vgr").write_bytes(b"ignored")

            discovered = suite.discover_match_pairs([root])
            self.assertEqual(len(discovered), 1)
            self.assertEqual(discovered[0].match_id, "match_one")
            self.assertEqual(discovered[0].vgr_path, root / "match_one.vgr")
            self.assertEqual(discovered[0].oracle_path, root / "match_one.jsonl")


class EndToEndSuiteTests(unittest.TestCase):
    def _run_cli(self, argv: list[str]) -> tuple[int, str, str]:
        out, err = io.StringIO(), io.StringIO()
        with redirect_stdout(out), redirect_stderr(err):
            code = suite.main(argv)
        return code, out.getvalue(), err.getvalue()

    def test_all_clean_matches_pass_and_write_json_summary(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            replays = root / "replays"
            oracle_dir = root / "oracle"
            report_dir = root / "reports"
            json_out = root / "summary.json"
            oracle_dir.mkdir()

            for suffix in ("0001", "0002"):
                room = f"12345678-0000-0000-0000-00000000{suffix}"
                write_manifest_match(replays, room, vgr_bytes=sample_vgr_bytes())
                (oracle_dir / f"{room}.jsonl").write_text(sample_oracle_lines(), encoding="utf-8")

            code, stdout, stderr = self._run_cli([
                str(replays),
                "--oracle-dir", str(oracle_dir),
                "--expected-matches", "2",
                "--jobs", "2",
                "--report-dir", str(report_dir),
                "--json-out", str(json_out),
            ])
            self.assertEqual(code, 0, f"stdout:\n{stdout}\nstderr:\n{stderr}")
            self.assertIn("PILLAR #5 SUITE PASS: 2/2 matches passed, 0 violations, 0 unmatched snapshots", stdout)
            summary = json.loads(json_out.read_text(encoding="utf-8"))
            self.assertTrue(summary["passed"])
            self.assertEqual(summary["passed_matches"], 2)
            self.assertEqual(summary["total_violations"], 0)
            self.assertEqual(summary["total_unmatched_snapshots"], 0)
            self.assertEqual(summary["total_missing_actors"], 0)
            self.assertEqual(len(list(report_dir.glob("*.report.json"))), 2)

    def test_violation_fails_strict_suite_with_peak_details(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            replays = root / "replays"
            oracle_dir = root / "oracle"
            oracle_dir.mkdir()

            ok_room = "aaaa0001-0000-0000-0000-000000000001"
            bad_room = "bbbb0002-0000-0000-0000-000000000002"
            write_manifest_match(replays, ok_room, vgr_bytes=sample_vgr_bytes())
            write_manifest_match(replays, bad_room, heroes=("Adagio",), vgr_bytes=sample_vgr_bytes())
            (oracle_dir / f"{ok_room}.jsonl").write_text(sample_oracle_lines(), encoding="utf-8")
            (oracle_dir / f"{bad_room}.jsonl").write_text(sample_oracle_lines(drift_hp=25.0), encoding="utf-8")

            code, stdout, _stderr = self._run_cli([
                str(replays),
                "--oracle-dir", str(oracle_dir),
                "--jobs", "1",
            ])
            self.assertEqual(code, 1)
            self.assertIn("PILLAR #5 SUITE FAIL: 1/2 matches passed, 1 violations", stdout)
            self.assertIn("hp=1", stdout)
            self.assertIn(bad_room, stdout)
            self.assertIn("actor 1500", stdout)

    def test_unmatched_snapshot_fails_strict_suite(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            replays = root / "replays"
            oracle_dir = root / "oracle"
            oracle_dir.mkdir()

            room = "cccc0003-0000-0000-0000-000000000003"
            write_manifest_match(replays, room, vgr_bytes=sample_vgr_bytes())
            (oracle_dir / f"{room}.jsonl").write_text(
                sample_oracle_lines(extra_unmatched_time=5.0), encoding="utf-8"
            )

            code, stdout, _stderr = self._run_cli([str(replays), "--oracle-dir", str(oracle_dir)])
            self.assertEqual(code, 1)
            self.assertIn("1 unmatched snapshots", stdout)

    def test_missing_oracle_jsonl_fails_instead_of_skipping(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            replays = root / "replays"
            room = "dddd0004-0000-0000-0000-000000000004"
            write_manifest_match(replays, room, vgr_bytes=sample_vgr_bytes())

            code, stdout, _stderr = self._run_cli([str(replays)])
            self.assertEqual(code, 1)
            self.assertIn("MISSING_ORACLE", stdout)
            self.assertIn("0/1 matches passed", stdout)

    def test_setup_errors_exit_two(self):
        with tempfile.TemporaryDirectory() as folder:
            empty = Path(folder) / "empty"
            empty.mkdir()
            code, _out, err = self._run_cli([str(empty)])
            self.assertEqual(code, 2)
            self.assertIn("no recorded VGR matches discovered", err)

            code, _out, err = self._run_cli([str(Path(folder) / "does_not_exist")])
            self.assertEqual(code, 2)
            self.assertIn("does not exist", err)

            replays = Path(folder) / "one"
            room = "eeee0005-0000-0000-0000-000000000005"
            write_manifest_match(replays, room, vgr_bytes=sample_vgr_bytes())
            (replays / f"{room}.jsonl").write_text(sample_oracle_lines(), encoding="utf-8")
            code, _out, err = self._run_cli([str(replays), "--expected-matches", "10"])
            self.assertEqual(code, 2)
            self.assertIn("expected 10 matches, discovered 1", err)


if __name__ == "__main__":
    unittest.main()
