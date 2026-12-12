"""Produce deterministic, offline game recordings for the parity scan."""

from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
DIFFICULTIES = ("medium", "very_easy")


def build(directory):
    # The test binaries are shared Cargo outputs. Windows prevents relinking
    # an executable while a recording is using it, so run isolated copies.
    command = [
        "cargo",
        "+1.100.0",
        "test",
        "--locked",
        "--lib",
        "--no-run",
        "-p",
        "halcyon-game",
        "-p",
        "halcyon-sim",
        "--message-format=json-render-diagnostics",
    ]
    messages = subprocess.check_output(command, cwd=ROOT)
    binaries = {}
    for line in messages.splitlines():
        entry = json.loads(line)
        if entry["reason"] != "compiler-artifact" or not entry.get("executable"):
            continue
        package = entry["target"]["name"].removeprefix("halcyon_")
        if package in ("game", "sim") and entry["profile"]["test"]:
            path = Path(entry["executable"])
            binaries[package] = shutil.copy2(path, directory / path.name)
    if binaries.keys() != {"game", "sim"}:
        raise ValueError("missing test executables")
    return binaries


def generate(suite):
    suite = suite.resolve()
    suite.mkdir(parents=True, exist_ok=False)
    jobs = [
        (
            "sim",
            "hero_special_event_inventory",
            {"HALCYON_QA_HERO_INVENTORY": suite / "inventory.json"},
        ),
        (
            "game",
            "seeded_hero_gameplay_campaign",
            {
                "HALCYON_QA_HERO_CAMPAIGN_DIR": suite / "blitz",
                "HALCYON_QA_HERO_CAMPAIGN_SEED": "20261124",
            },
        ),
        *(
            (
                "game",
                "offline_ai_5v5_reference_roster",
                {
                    "HALCYON_QA_AI_REPLAY_DIR": suite / difficulty,
                    "HALCYON_QA_SOLO_DIFFICULTY": difficulty,
                },
            )
            for difficulty in DIFFICULTIES
        ),
        (
            "game",
            "offline_ai_aral_reference_rosters",
            {"HALCYON_QA_AI_REPLAY_DIR": suite / "aral"},
        ),
    ]

    def record(index):
        package, test, settings = jobs[index]
        print("Recording", test, *settings.values(), flush=True)
        env = {k: v for k, v in os.environ.items() if not k.startswith("HALCYON_QA_")}
        env.update({k: str(v) for k, v in settings.items()})
        command = [binaries[package], test]
        if package == "game":
            command.append("--ignored")
        log = suite / f"record-{index}.log"
        with log.open("wb") as handle:
            result = subprocess.run(
                command, cwd=ROOT, env=env, stdout=handle, stderr=subprocess.STDOUT
            )
        if result.returncode or "1 passed;" not in log.read_text(
            encoding="utf-8", errors="replace"
        ):
            return log.name
        return None

    with tempfile.TemporaryDirectory(dir=suite) as temporary:
        binaries = build(Path(temporary))
        with ThreadPoolExecutor(max_workers=3) as workers:
            return [name for name in workers.map(record, range(len(jobs))) if name]
