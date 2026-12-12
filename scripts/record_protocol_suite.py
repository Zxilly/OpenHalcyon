"""Produce deterministic, offline game recordings for the parity scan."""

from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[1]
DIFFICULTIES = ("medium", "very_easy")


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
        command = [
            "cargo",
            "+1.100.0",
            "test",
            "--locked",
            "-p",
            f"halcyon-{package}",
            "--lib",
            test,
            "--",
        ]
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

    # Each process has a private world, output tree and environment. Let Cargo
    # coordinate the shared build. Keep game simulations bounded on workstations.
    with ThreadPoolExecutor(max_workers=3) as workers:
        return [name for name in workers.map(record, range(len(jobs))) if name]
