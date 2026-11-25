"""Run ordinary, preverified native replay QA on one device adapter at a time."""

import argparse
from contextlib import contextmanager
import hashlib
import json
import os
import re
from pathlib import Path
import shutil
import subprocess
import sys
import time
from uuid import UUID

HERE = Path(__file__).resolve().parent
REPO = HERE.parent
F4FA = "f4faff7c-6ff9-fff7-831b-d68f294cff41"
MIB = 1024 * 1024


def read(path):
    return json.loads(path.read_text(encoding="utf-8"))


def save(path, value):
    temporary = path.with_suffix(".tmp")
    with temporary.open("w", encoding="utf-8") as output:
        json.dump(value, output, ensure_ascii=False, indent=2)
        output.write("\n")
        output.flush()
        os.fsync(output.fileno())
    temporary.replace(path)


@contextmanager
def exclusive(root):
    with (root / "campaign.lock").open("a+b") as lock:
        lock.seek(0)
        if os.name == "nt":
            import msvcrt
            msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield


def corpus(roots, seeds):
    for root in sorted(roots):
        campaign = read(root / "campaign.json")
        if campaign.get("complete") is not True or campaign["mode"] != "blitz_bots_solo":
            raise ValueError(f"incomplete or unsupported campaign: {root}")
        if seeds and campaign["seed"] not in seeds:
            continue
        for match in campaign["matches"]:
            outcome = match["outcome"]
            room = outcome["room"]
            if str(UUID(room)) != room:
                raise ValueError(f"noncanonical room UUID in {root}")
            if room != F4FA:
                yield room, root / room, campaign, outcome


def invoke(command, log, timeout, environment=None):
    with log.open("xb") as output:
        subprocess.run(command, cwd=REPO, stdout=output, stderr=subprocess.STDOUT,
                       timeout=timeout, check=True, shell=False, env=environment)


def verify_expected(terminal, outcome, bundle):
    roster = [(row["hero"], row["team"]) for row in terminal["actors"]]
    expected_roster = [(row["hero"], row["team"] + 1) for row in outcome["heroes"]]
    bundle_roster = [(row["hero"], row["team"] + 1) for row in bundle["heroes"]]
    if (terminal["room"] != outcome["room"] or terminal["room"] != bundle["match_uuid"]
            or terminal["terminal_tick"] != outcome["final_tick"]
            or terminal["terminal_tick"] != bundle["terminal_tick"]
            or terminal["team_points"] != bundle["team_points"]
            or terminal["winning_wire_team"] != bundle["winning_wire_team"]
            or terminal["winning_wire_team"] != outcome["winner"] + 1
            or roster != expected_roster or roster != bundle_roster):
        raise ValueError("typed terminal, seed outcome or replay bundle do not agree")


def classify(result, room, expected_status):
    if result.get("version") != 1 or result.get("room") != room or result.get("status") != expected_status:
        raise ValueError(f"missing {expected_status} receipt bound to {room}")


def keep_visual_evidence(job_dir, result):
    device = job_dir / "device"
    evidence = job_dir / "evidence"

    def safe_path(relative):
        source = (device / relative).resolve()
        if not source.is_relative_to(device.resolve()) or not source.is_file():
            raise ValueError("device evidence path is outside the capture or missing")
        return source

    def keep(relative, name):
        if relative:
            evidence.mkdir(exist_ok=True)
            shutil.copyfile(safe_path(relative), evidence / name)

    if result.get("playback_frames"):
        frames = [json.loads(line) for line in safe_path(result["playback_frames"])
                  .read_text(encoding="utf-8").splitlines()]
        hud = [frame["image"] for frame in frames if frame["scene"] == "hud"]
        if not hud or not frames or frames[-1]["scene"] != "settled":
            raise ValueError("complete capture lacks an initial HUD or final scoreboard")
        keep(hud[0], "playback-first-hud.png")
        keep(hud[-1], "playback-last-hud.png")
        keep(frames[-1]["image"], "playback-settlement.png")
    keep(result.get("carrier_settlement"), "carrier-settlement.png")
    keep(result.get("native_chunk_access"), "native-chunk-access.png")
    keep(result.get("restore"), "restore.png")
    keep(result.get("native_chunk_access_ui"), "native-chunk-access.xml")
    keep(result.get("restore_ui"), "restore.xml")
    keep(result.get("api_staging"), "staged.api.json")
    keep(result.get("mount_api"), "mount.api.json")
    keep(result.get("playback_request_api"), "playback-start.api.json")
    keep(result.get("playback_terminal_api"), "playback-terminal.api.json")
    keep(result.get("native_chunk_access_api"), "native-chunk-access.api.json")
    keep(result.get("restore_api"), "restore.api.json")


def approved_bundles(path):
    audit = read(path)
    approved = {}
    for entry in audit["matches"]:
        room = str(UUID(entry["room"]))
        digest = entry["bundle_sha256"]
        bundle = Path(entry["bundle"]).resolve()
        if (entry["room"] != room or room in approved or not re.fullmatch(r"[0-9a-f]{64}", digest)
                or bundle.parent != path.parent / "bundles" or bundle.name != f"{room}.ohreplay.zip"
                or entry["zone_audit"]["anomalies"] != []):
            raise ValueError("invalid zone-verified replay allowlist entry")
        approved[room] = (bundle, digest)
    if not approved or audit["verified_rooms"] != len(approved):
        raise ValueError("zone-verified replay allowlist count mismatch")
    return approved


def prepare_bundle(args, room, source, bundle_path, native, log_path):
    reviewed = getattr(args, "approved_bundle_entries", None)
    if reviewed is None:
        invoke([*native, "export", str(source), str(bundle_path)], log_path, args.host_timeout)
    else:
        original, digest = reviewed[room]
        shutil.copyfile(original, bundle_path)
        with bundle_path.open("rb") as archive:
            if hashlib.file_digest(archive, "sha256").hexdigest() != digest:
                raise ValueError("device bundle differs from the independently approved SHA-256")
        save(log_path, {"reviewed_archive": str(original), "sha256": digest})


def bind_health_witness(campaign, room, source, job_dir):
    matches = [entry for entry in campaign.get("matches", []) if entry["outcome"]["room"] == room]
    if not matches or "health_witness_sha256" not in matches[0]:
        return {}
    digest = matches[0]["health_witness_sha256"]
    if len(matches) != 1 or not isinstance(digest, str) or not re.fullmatch(r"[0-9a-f]{64}", digest):
        raise ValueError("invalid authoritative replay health witness identity")
    payload = (source / "health-witness.jsonl").read_bytes()
    if hashlib.sha256(payload).hexdigest() != digest:
        raise ValueError("authoritative replay health witness hash mismatch")
    copy = job_dir / "health-witness.jsonl"
    with copy.open("xb") as file:
        file.write(payload)
        file.flush()
        os.fsync(file.fileno())
    return {"health_witness": str(copy.resolve()), "health_witness_sha256": digest}


def run_job(args, job_dir, room, source, campaign, outcome, transition):
    job_dir.mkdir(exist_ok=False)
    bundle_path = job_dir / "replay.ohreplay.zip"
    typed_path = job_dir / "host-expected.json"
    device_dir = job_dir / "device"
    native = [sys.executable, str(HERE / "export_native_replay.py")]
    prepare_bundle(args, room, source, bundle_path, native, job_dir / "export.log")
    invoke([*native, "verify", str(source), str(bundle_path)], job_dir / "verify.log", args.host_timeout)
    invoke(["cargo", "+1.100.0", "run", "--quiet", "--locked", "-p", "halcyon-protocol",
            "--example", "campaign_replay_check", "--", str(source)],
           job_dir / "typed-terminal.log", args.host_timeout)
    terminal, = read(job_dir / "typed-terminal.log")
    bundle = read(job_dir / "verify.log")
    verify_expected(terminal, outcome, bundle)
    save(typed_path, terminal)
    with bundle_path.open("rb") as archive:
        bundle_sha256 = hashlib.file_digest(archive, "sha256").hexdigest()
    preverified_sha = getattr(args, "expect_bundle_sha256", None)
    if preverified_sha is not None and preverified_sha != bundle_sha256:
        raise ValueError("regression bundle does not match the independently validated candidate")
    if getattr(args, "different_from", None) == bundle_sha256:
        raise ValueError("regression bundle is unchanged from the known failing archive")
    job = job_dir / "job.json"
    save(job, {
        "version": 1, "room": room, "seed": campaign["seed"], "world_seed": outcome["world_seed"],
        "reuse_verified_staging": bool(getattr(args, "reuse_verified_staging", False)),
        "bundle": str(bundle_path), "bundle_sha256": bundle_sha256,
        "host_expected": str(typed_path), "device_directory": str(device_dir),
        "device_result": str(device_dir / "device-result.json"),
        "acceptance": str(job_dir / "acceptance.json"),
        **bind_health_witness(campaign, room, source, job_dir),
    })
    transition("device")
    try:
        invoke([sys.executable, str(args.runner), "--job", str(job)], job_dir / "runner.log", args.device_timeout)
    except subprocess.CalledProcessError:
        receipt = device_dir / "device-result.json"
        if receipt.is_file():
            reject_device_failure(read(receipt), room)
        raise
    accept_job(args, job_dir, room, transition)


def reject_device_failure(device_result, room):
    if (device_result.get("version") == 1 and device_result.get("room") == room
            and device_result.get("status") == "failed"):
        raise ValueError(f"device adapter failed: {device_result.get('error', 'see device receipt')}")


def accept_job(args, job_dir, room, transition):
    job = job_dir / "job.json"
    device_result = read(job_dir / "device" / "device-result.json")
    if device_result.get("status") == "failed":
        transition("device")
        reject_device_failure(device_result, room)
    classify(device_result, room, "completed")
    transition("acceptance")
    acceptance = job_dir / "acceptance.json"
    try:
        invoke([sys.executable, str(args.acceptor), "--job", str(job)], job_dir / "acceptor.log", args.host_timeout)
    except subprocess.CalledProcessError:
        if acceptance.is_file():
            rejected = read(acceptance)
            if rejected.get("version") == 1 and rejected.get("room") == room:
                verdict = rejected.get("status")
                if verdict in {"failed", "inconclusive"}:
                    raise ValueError(f"independent acceptance {verdict}: {rejected.get('reason', 'see acceptance receipt')}")
        raise
    classify(read(acceptance), room, "accepted")
    if not args.keep_accepted:
        keep_visual_evidence(job_dir, device_result)
    if tree_bytes(job_dir) > args.job_mib * MIB:
        raise ValueError("job evidence exceeded the configured limit; retained for review")
    if device_result.get("controller_files"):
        transition("cleanup")
        invoke([sys.executable, str(args.runner), "--cleanup-job", str(job)],
               job_dir / "cleanup.log", args.host_timeout)
    transition("accepted")


def adopt_job(args, job_dir, room, source, campaign, outcome, transition):
    job = read(job_dir / "job.json")
    expected = job_dir / "host-expected.json"
    bundle = job_dir / "replay.ohreplay.zip"
    paths = {"bundle": bundle, "host_expected": expected, "device_directory": job_dir / "device",
             "device_result": job_dir / "device" / "device-result.json",
             "acceptance": job_dir / "acceptance.json"}
    if (job.get("version") != 1 or job.get("room") != room or job.get("seed") != campaign["seed"]
            or job.get("world_seed") != outcome["world_seed"]
            or any(Path(job[key]).resolve() != value for key, value in paths.items())):
        raise ValueError("existing job identity or paths differ from campaign output")
    with bundle.open("rb") as archive:
        if hashlib.file_digest(archive, "sha256").hexdigest() != job["bundle_sha256"]:
            raise ValueError("existing job bundle hash changed")
    invoke([sys.executable, str(HERE / "export_native_replay.py"), "verify", str(source), str(bundle)],
           job_dir / "adopt-verify.log", args.host_timeout)
    invoke(["cargo", "+1.100.0", "run", "--quiet", "--locked", "-p", "halcyon-protocol",
            "--example", "campaign_replay_check", "--", str(source)],
           job_dir / "adopt-terminal.log", args.host_timeout)
    terminal, = read(job_dir / "adopt-terminal.log")
    verify_expected(terminal, outcome, read(job_dir / "adopt-verify.log"))
    if terminal != read(expected):
        raise ValueError("existing typed witness does not match the source")
    accept_job(args, job_dir, room, transition)


def tree_bytes(root):
    return sum(path.stat().st_size for path in root.rglob("*") if path.is_file())


def prune(job_dir):
    # The source corpus is immutable. Accepted receipts remain available after
    # cleanup; any interrupted or failed case retains its full job directory.
    for name in ["replay.ohreplay.zip", "export.log", "verify.log", "typed-terminal.log"]:
        (job_dir / name).unlink(missing_ok=True)
    device = job_dir / "device"
    for entry in device.iterdir():
        if entry.name == "device-result.json":
            continue
        if entry.is_dir() and not entry.is_symlink():
            shutil.rmtree(entry)
        else:
            entry.unlink()


def publish_failure(args, root, room, record):
    job_dir = root / room
    job_dir.mkdir(exist_ok=True)
    receipt = job_dir / "failure.json"
    if receipt.exists():
        return
    save(receipt, {"version": 1, "room": room, **record})
    callback = getattr(args, "failure_callback", None)
    if callback is None:
        return
    # Commit the one-shot claim before launch. A worker loss after claiming is
    # intentionally ambiguous and never launches the callback again.
    claim = job_dir / "failure-callback.json"
    if claim.exists():
        return
    save(claim, {"status": "claimed"})
    try:
        invoke([sys.executable, str(callback), str(receipt)],
               job_dir / "failure-callback.log", args.callback_timeout)
    except (OSError, subprocess.SubprocessError) as error:
        save(claim, {"status": "failed", "reason": str(error)})
    else:
        save(claim, {"status": "finished"})


def controller_bytes():
    profile = os.environ.get("OH_NATIVE_REPLAY_QA_ROOT")
    if not profile:
        return 0
    control = Path(profile) / "passive-game-crashes-20261124"
    artifacts = (path for path in control.iterdir()
                 if re.fullmatch(r"(?:ui-job[0-9a-f]{12}\.(?:json|png)|frames-job[0-9a-f]{12}|staged-owned-[0-9a-f]{64})", path.name))
    return sum(tree_bytes(path) if path.is_dir() else path.stat().st_size for path in artifacts)


def reserve(args, root, budget):
    if tree_bytes(root) + controller_bytes() + budget * MIB > args.retain_mib * MIB:
        raise ValueError("retention budget cannot reserve the next operation")
    if shutil.disk_usage(root).free < (budget + args.free_mib) * MIB:
        raise ValueError("disk free space cannot safely reserve the next operation")


def generated_roots(root):
    generated = root / "generated"
    return sorted(path for path in generated.glob("seed-*") if path.is_dir())


def retire_generated(root, jobs, excluded=()):
    for source in generated_roots(root):
        rooms = [room for _, room, _, _ in corpus([source], None)]
        if not all(room.name in excluded or jobs.get(room.name, {}).get("status")
                   in {"accepted", "acknowledged"} for room in rooms):
            continue
        for room in rooms:
            if jobs.get(room.name, {}).get("status") == "acknowledged" and room.exists():
                room.replace(root / room.name / "failed-source")
        provenance = root / "seeds"
        provenance.mkdir(exist_ok=True)
        manifest = read(source / "campaign.json")
        save(provenance / f"{source.name}.json", {
            "seed": manifest["seed"],
            "rooms": [room.name for room in rooms],
            "excluded": [room.name for room in rooms if room.name in excluded],
        })
        shutil.rmtree(source)


def produce(args, root, state, state_path):
    reserve(args, root, args.producer_mib)
    seed = state.get("next_seed", args.produce_from)
    used_seeds = {read(path / "campaign.json")["seed"] for path in args.corpus}
    while seed in used_seeds:
        seed += 1
    if seed > 2**64 - 1:
        raise ValueError("ordinary campaign seed range exhausted")
    parent = root / "generated"
    parent.mkdir(exist_ok=True)
    staging = parent / f"pending-{seed}"
    published = parent / f"seed-{seed}"
    state["production"] = {"seed": seed, "status": "generating"}
    state["next_seed"] = seed + 1
    save(state_path, state)
    environment = dict(os.environ, HALCYON_QA_HERO_CAMPAIGN_DIR=str(staging),
                       HALCYON_QA_HERO_CAMPAIGN_SEED=str(seed))
    invoke(["cargo", "+1.100.0", "test", "--locked", "-p", "halcyon-game", "--lib",
            "seeded_hero_gameplay_campaign", "--", "--ignored", "--nocapture"],
           parent / f"seed-{seed}-generate.log", args.producer_timeout, environment)
    verification = parent / f"seed-{seed}-verify.log"
    invoke([sys.executable, str(HERE / "verify_hero_campaign.py"), str(staging)],
           verification, args.host_timeout)
    report = read(verification)
    manifest = read(staging / "campaign.json")
    existing_rooms = {room for room, *_ in corpus(args.corpus, None)}
    new_rooms = {room for room, *_ in corpus([staging], None)}
    if not new_rooms or new_rooms & (existing_rooms | state["jobs"].keys()):
        raise ValueError("producer generated an empty or repeated room set")
    if report.get("seed") != seed or manifest.get("seed") != seed:
        raise ValueError("producer verified a different seed")
    if tree_bytes(staging) > args.producer_mib * MIB:
        raise ValueError(f"generated seed {seed} exceeded the configured budget; retained for review")
    staging.replace(published)
    state["production"]["status"] = "published"
    save(state_path, state)
    for path in [parent / f"seed-{seed}-generate.log", verification]:
        path.unlink()


def stop(root, reason):
    root.mkdir(parents=True, exist_ok=True)
    try:
        with exclusive(root):
            save(root / "stop.json", {"version": 1, "status": "stopped", "reason": reason})
    except OSError as error:
        print(f"Could not write stop receipt: {error}", file=sys.stderr)


def run(args):
    root = args.output.resolve()
    root.mkdir(parents=True, exist_ok=True)
    state_path = root / "progress.json"
    with exclusive(root):
        (root / "stop.json").unlink(missing_ok=True)
        state = read(state_path) if state_path.exists() else {"version": 1, "jobs": {}}
        if state.get("version") != 1:
            raise ValueError("unsupported progress version")
        production = state.get("production", {})
        if production.get("status") == "generating":
            raise ValueError(f"producer seed {production['seed']} was interrupted or failed; retained for review")
        jobs = state["jobs"]
        failed = []
        for room, record in jobs.items():
            if record["status"] not in {"accepted", "failed", "acknowledged"}:
                record.update(status="failed", reason=f"interrupted in {record['status']}; inspect evidence before proceeding")
                save(state_path, state)
            if record["status"] == "failed":
                publish_failure(args, root, room, record)
                failed.append(room)
        if failed:
            if failed != [args.acknowledge]:
                raise ValueError(f"paused after failed job(s): {', '.join(failed)}")
            jobs[failed[0]]["status"] = "acknowledged"
            save(state_path, state)
        elif args.acknowledge:
            raise ValueError("no matching failed job to acknowledge")

        excluded = set(getattr(args, "exclude_room", None) or ())
        selected_room = getattr(args, "room", None)

        def eligible(row):
            return row[0] not in jobs and row[0] not in excluded and (
                selected_room is None or row[0] == selected_room)
        completed = 0
        adopt = getattr(args, "adopt_job", None)
        if adopt is not None:
            room = str(UUID(adopt.parent.name))
            if adopt != root / room / "job.json":
                raise ValueError("adopted job.json must be in its room directory within --output")
            if room in jobs:
                raise ValueError(f"room {room} already has persisted campaign state")
            ready = next((row for row in corpus(args.corpus, args.seed) if row[0] == room), None)
            if ready is None:
                raise ValueError("adopted room is absent from the source corpus")
            if not (root / room / "device" / "device-result.json").is_file():
                raise ValueError("adopted room has no final device receipt")
        else:
            ready = None
        while args.limit is None or completed < args.limit:
            if (root / "pause-requested").is_file():
                return completed
            if not getattr(args, "corpus_only", False):
                retire_generated(root, jobs, excluded)
            available = ready or next(filter(eligible, corpus(args.corpus, args.seed)), None)
            if available is None and not getattr(args, "corpus_only", False):
                available = next(filter(eligible, corpus(generated_roots(root), None)), None)
            if available is None and getattr(args, "produce_from", None) is not None:
                produce(args, root, state, state_path)
                continue
            if available is None:
                if not args.follow:
                    return completed
                time.sleep(args.poll_seconds)
                continue
            if ready is None:
                reserve(args, root, args.job_mib)
            room, source, campaign, outcome = available
            job_dir = root / room
            record = {"seed": campaign["seed"], "world_seed": outcome["world_seed"]}
            jobs[room] = record

            def transition(status, **details):
                record.update(status=status, **details)
                save(state_path, state)

            transition("preparing")
            print(f"{room} seed={campaign['seed']} world_seed={outcome['world_seed']}", flush=True)
            try:
                if ready is not None:
                    adopt_job(args, job_dir, room, source, campaign, outcome, transition)
                    ready = None
                else:
                    run_job(args, job_dir, room, source, campaign, outcome, transition)
            except (OSError, KeyError, ValueError, KeyboardInterrupt, subprocess.SubprocessError) as error:
                phase = record["status"]
                transition("failed", phase=phase, reason=str(error) or type(error).__name__)
                publish_failure(args, root, room, record)
                raise ValueError(f"{room} failed in {phase}: {error}; evidence retained at {job_dir}") from error
            if not args.keep_accepted:
                prune(job_dir)
            completed += 1
        return completed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--corpus", type=lambda path: Path(path).resolve(), action="append", required=True)
    parser.add_argument("--seed", type=int, action="append")
    parser.add_argument("--room", type=lambda value: str(UUID(value)),
                        help="run only an explicitly selected ordinary source room")
    parser.add_argument("--different-from", type=str.lower, metavar="PRIOR_BUNDLE_SHA256",
                        help="require a byte-distinct regenerated bundle before dispatch")
    parser.add_argument("--expect-bundle-sha256", type=str.lower, metavar="VALIDATED_SHA256",
                        help="require the independently audited regression archive digest")
    parser.add_argument("--reuse-verified-staging", action="store_true",
                        help="allow this exact regression to read a preserved same-hash transfer copy")
    parser.add_argument("--exclude-room", type=lambda value: str(UUID(value)), action="append",
                        help="skip a room independently witnessed outside this output root")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--bundle-allowlist", type=lambda path: Path(path).resolve(),
                        help="use each fixed cohort room's independently verified archive and SHA-256")
    parser.add_argument("--adopt-job", type=lambda path: Path(path).resolve(),
                        help="verify an existing room and device receipt without rerunning it")
    parser.add_argument("--runner", type=lambda path: Path(path).resolve(), required=True)
    parser.add_argument("--acceptor", type=lambda path: Path(path).resolve(), required=True)
    parser.add_argument("--limit", type=int)
    inventory = parser.add_mutually_exclusive_group()
    inventory.add_argument("--follow", action="store_true")
    inventory.add_argument("--corpus-only", action="store_true",
                           help="stop after the explicit corpus without consuming generated rooms")
    inventory.add_argument("--produce-from", type=int, metavar="SEED",
                           help="generate and verify one new ordinary seed when the queue needs more")
    parser.add_argument("--producer-timeout", type=int, default=1800)
    parser.add_argument("--producer-mib", type=int, default=384)
    parser.add_argument("--poll-seconds", type=int, default=60)
    parser.add_argument("--host-timeout", type=int, default=300)
    parser.add_argument("--device-timeout", type=int, default=1800)
    parser.add_argument("--job-mib", type=int, default=256)
    parser.add_argument("--free-mib", type=int, default=1024)
    parser.add_argument("--retain-mib", type=int, default=2048)
    parser.add_argument("--keep-accepted", action="store_true")
    parser.add_argument("--acknowledge", metavar="FAILED_ROOM")
    parser.add_argument("--failure-callback", type=lambda path: Path(path).resolve(),
                        help="optional local Python script, invoked once with the persisted failure JSON path")
    parser.add_argument("--callback-timeout", type=int, default=180)
    args = parser.parse_args()
    values = [args.poll_seconds, args.host_timeout, args.device_timeout, args.job_mib, args.free_mib, args.retain_mib, args.callback_timeout,
              args.producer_timeout, args.producer_mib]
    if any(value <= 0 for value in values) or (args.limit is not None and args.limit <= 0):
        parser.error("limits and timeouts must be positive")
    if args.room is not None and (args.follow or args.produce_from is not None or args.adopt_job is not None):
        parser.error("an explicit room requires a finite fresh attempt without a producer")
    if args.different_from is not None and (args.room is None or not re.fullmatch(r"[0-9a-f]{64}", args.different_from)):
        parser.error("--different-from requires --room and a 64-digit previous bundle SHA-256")
    if args.expect_bundle_sha256 is not None and (args.room is None or not
            re.fullmatch(r"[0-9a-f]{64}", args.expect_bundle_sha256)):
        parser.error("--expect-bundle-sha256 requires --room and a 64-digit validated bundle SHA-256")
    if args.reuse_verified_staging and args.expect_bundle_sha256 is None:
        parser.error("--reuse-verified-staging requires an independently pinned archive")
    if args.produce_from is not None and not 0 <= args.produce_from <= 2**64 - 1:
        parser.error("producer seed must fit in an unsigned 64-bit integer")
    if args.bundle_allowlist is not None:
        if not args.corpus_only or args.room is not None or args.adopt_job is not None:
            parser.error("--bundle-allowlist requires a fixed corpus without room overrides")
        args.approved_bundle_entries = approved_bundles(args.bundle_allowlist)
        selected = [row[0] for row in corpus(args.corpus, args.seed)]
        if len(selected) != len(args.approved_bundle_entries) or set(selected) != set(args.approved_bundle_entries):
            parser.error("selected corpus is not the independently verified room set")
    failed_trial = False
    if args.adopt_job is not None:
        try:
            prior = read(args.adopt_job.parent / "device" / "device-result.json")
            failed_trial = (prior.get("version") == 1
                            and prior.get("room") == args.adopt_job.parent.name
                            and prior.get("status") == "failed")
        except (OSError, ValueError):
            pass
    if not failed_trial and (not args.runner.is_file() or not args.acceptor.is_file()):
        reason = "both the runner and acceptance script must exist"
        stop(args.output.resolve(), reason)
        parser.exit(1, f"Replay campaign stopped: {reason}\n")
    if args.failure_callback is not None and not args.failure_callback.is_file():
        parser.error("failure callback script must exist")
    try:
        completed = run(args)
    except KeyboardInterrupt:
        stop(args.output.resolve(), "stopped by operator")
        parser.exit(130, "Replay campaign stopped by operator.\n")
    except (OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
        stop(args.output.resolve(), str(error))
        parser.exit(1, f"Replay campaign stopped: {error}\n")
    root = args.output.resolve()
    if (root / "pause-requested").is_file():
        reason = "operator-requested pause at a job boundary"
    elif completed == args.limit:
        reason = "requested job limit reached"
    else:
        reason = "all available compatible captures were processed"
    stop(root, reason)
    print(f"Accepted {completed} new job(s).")
    return 0


if __name__ == "__main__":
    sys.exit(main())
