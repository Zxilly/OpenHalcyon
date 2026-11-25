"""Accept a normal generated Blitz playback only with complete, independent evidence."""
import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import re
import sys
from uuid import UUID
from xml.etree import ElementTree
from zipfile import BadZipFile, ZipFile

from check_native_playback import GAME_PACKAGE, MAX_CONTEXT_GAP_SECONDS, read_rows, time_of
from native_replay_visuals import board, replay_clock, screen
from native_replay_health_visual import check_health

HUD_PROGRESS = 25
MAX_CAPTURE_GAP = 15


class Verdict(Exception):
    def __init__(self, status, reason):
        super().__init__(reason)
        self.status = status


def require(condition, message, status="inconclusive"):
    if not condition:
        raise Verdict(status, message)


def read(path):
    return json.loads(path.read_text(encoding="utf-8-sig"))


def artifact(directory, relative):
    relative = Path(relative)
    resolved = (directory / relative).resolve()
    require(not relative.is_absolute() and resolved.is_relative_to(directory) and resolved.is_file(),
            "missing or external capture artifact")
    return resolved


def timestamps(rows, limit):
    return all((time_of(b) - time_of(a)).total_seconds() <= limit for a, b in zip(rows, rows[1:]))


def with_clock(images, duration):
    observed = []
    # A pixel read must agree with motion over wall time. A single noisy digit cannot establish progress.
    for row, image in images:
        clock = replay_clock(image)
        if clock is not None and 0 <= clock < duration:
            observed.append((time_of(row), clock, row["image"]))
    for first in observed:
        if first[1] > min(60, duration // 2):
            continue
        progression = [point for point in observed if point[0] >= first[0]
                       and abs((point[0] - first[0]).total_seconds() - (point[1] - first[1])) <= 5]
        if (len(progression) >= 3 and progression[-1][1] >= duration - 28
                and progression[-1][1] - first[1] >= HUD_PROGRESS):
            return [{"time": when.isoformat(), "seconds": seconds, "image": path}
                    for when, seconds, path in (progression[0], progression[len(progression) // 2], progression[-1])]
    return []


def ui_text(path):
    raw = path.read_text(encoding="utf-8-sig")
    root = ElementTree.fromstring(raw)
    return "\n".join(node.get("text", "") for node in root.iter("node")
                     if node.get("package") == GAME_PACKAGE)


def process_evidence(result, directory, frames):
    exits = result.get("process_exits")
    require(isinstance(exits, list), "Android exit census missing")
    require(not exits, "new Android application process exit during the observation", "failed")
    context = read_rows(artifact(directory, result["process_samples"]))
    start = time_of({"time": result["playback_selected_at"]})
    end = time_of({"time": result["observation_ended_at"]})
    require(start <= time_of(frames[0]) <= time_of(frames[-1]) <= end,
            "capture lies outside replay selection window")
    prior = [row for row in context if time_of(row) <= start]
    active = [row for row in context if start < time_of(row) <= end]
    require(prior and active, "missing PID baseline or in-playback samples")
    relevant = [prior[-1], *active]
    pid = str(relevant[0].get("game_pid"))
    require(pid.isdecimal() and int(pid) > 0, "visible game PID could not be established")
    for row in relevant:
        other = str(row.get("game_pid"))
        require(not other.isdecimal() or other == pid, "game PID changed during playback", "failed")
        require(other == pid and row.get("game_activity_visible") is True,
                "game visibility or PID missing during playback")
    require(timestamps([*relevant, {"time": end.isoformat()}], MAX_CONTEXT_GAP_SECONDS),
            "game PID sampling gap during playback")
    return {"pid": int(pid), "samples": len(relevant), "new_exits": 0}


def verify_picker_capture(path):
    # The ordinary picker may rotate to portrait. XML independently proves its controls.
    from PIL import Image

    with Image.open(path) as image:
        require(image.format == "PNG" and sorted(image.size) in ([1080, 2250], [1080, 2340]),
                "unrecognized replay picker capture geometry")
        image.verify()


def replay_access_evidence(result, directory, digest, carrier, room, process, chunk_count, tick):
    if "api_staging" not in result:
        for key in ("native_chunk_access", "restore"):
            verify_picker_capture(artifact(directory, result[key]))
        access = ui_text(artifact(directory, result["native_chunk_access_ui"]))
        restoration = ui_text(artifact(directory, result["restore_ui"]))
        restored = any(line in ("Original recording restored.",
                       "Original recording restored. The private backup was also kept.")
                       for line in restoration.splitlines())
        return access, restored
    staged = {"sha256": digest, "match_uuid": room, "chunks": chunk_count, "terminal_tick": tick}
    staged_before = read(artifact(directory, result["api_staging"]))
    require(staged_before["staged"] == staged and staged_before["mounted"] is False,
            "native replay API staging identity mismatch", "failed")
    mount = read(artifact(directory, result["mount_api"]))
    require(mount["archive_sha256"] == digest and mount["carrier_uuid"] == carrier
            and str(UUID(mount["session_uuid"])) == mount["session_uuid"],
            "native replay API mount identity mismatch", "failed")
    requested = read(artifact(directory, result["playback_request_api"]))
    require(requested["playback_requested"] is True, "native replay API did not request playback")
    terminal = read(artifact(directory, result["playback_terminal_api"]))
    require(terminal["scene"] == "replay_settlement" and terminal["playback_requested"] is True,
            "native replay API did not confirm the completed replay scene")
    access = read(artifact(directory, result["native_chunk_access_api"]))
    require(access["native_reads_observed"] is True
            and access["native_chunks_opened"] == chunk_count
            and access["native_chunks_accessed"] == chunk_count,
            "native replay API lacks independent chunk access evidence")
    require(access["mounted"] is True and mount["state"]["mounted"] is True
            and access["staged"] == mount["state"]["staged"] == staged
            and int(access["pid"]) == int(mount["state"]["pid"]) == process["pid"],
            "native replay API access evidence does not match the mounted archive", "failed")
    restore = read(artifact(directory, result["restore_api"]))
    restored = (restore["response"]["mounted"] is False and restore["state"]["mounted"] is False
                and restore["state"]["staged"] == staged
                and int(restore["state"]["pid"]) == process["pid"])
    screen(artifact(directory, result["restore"]))
    return access["observation"], restored


def validate(job, output):
    room = str(UUID(job["room"]))
    require(job["version"] == 1 and job["room"] == room, "unsupported job schema", "failed")
    directory = Path(job["device_directory"]).resolve()
    result_file = Path(job["device_result"]).resolve()
    require(result_file.is_relative_to(directory), "device receipt is outside its capture directory", "failed")
    result = read(result_file)
    host = read(Path(job["host_expected"]))
    require(result.get("version") == 1 and result.get("room") == room == host.get("room"),
            "room mismatch between job, device receipt and host witness", "failed")
    require(not result.get("process_exits"), "device ended with a new process exit", "failed")
    require(result.get("status") == "completed", "device adapter did not complete the playback and restore")
    carrier = str(UUID(result["carrier_room"]))
    require(carrier != room, "carrier and generated room identities coincide", "failed")
    output["carrier_room"] = carrier
    bundle = Path(job["bundle"])
    with bundle.open("rb") as source:
        digest = hashlib.file_digest(source, "sha256").hexdigest()
    require(digest == job["bundle_sha256"] == result["archive_sha256"],
            "device archive digest differs from the job", "failed")
    with ZipFile(bundle) as source:
        metadata = json.loads(source.read("replay.json"))
    require(metadata.get("match_uuid") == room and metadata.get("version") == 1
            and metadata.get("team_points") == host.get("team_points")
            and metadata.get("terminal_tick") == host.get("terminal_tick"),
            "bundle manifest disagrees with host witness", "failed")
    chunk_count = len(metadata["chunks"])
    require(chunk_count > 0 and chunk_count == host["chunks"], "bundle chunk inventory differs", "failed")
    output["archive_sha256"] = digest

    frames = read_rows(artifact(directory, result["playback_frames"]))
    require(3 <= len(frames) <= 480, "missing or excessive playback frame observations")
    require(timestamps(frames, MAX_CAPTURE_GAP), "playback frame sampling gap")
    require(len({row["image"] for row in frames}) == len(frames), "reused playback screenshot path")
    require(frames[-1].get("scene") == "settled", "native terminal frame absent")
    require(not any(row.get("scene") == "disconnected" for row in frames),
            "connection interruption observed during replay", "failed")

    last_path = artifact(directory, frames[-1]["image"])
    terminal = board(last_path)
    carrier_board = board(artifact(directory, result["carrier_settlement"]), include_seats=False)
    require(terminal is not None and carrier_board is not None, "could not read both native results screens")
    output.update(terminal=terminal, carrier_terminal=carrier_board)
    images = [(row, artifact(directory, row["image"])) for row in frames[:-1] if row.get("scene") == "hud"]
    health_file = job.get("health_witness")
    health_sha = job.get("health_witness_sha256")
    if health_file is not None or health_sha is not None:
        require(isinstance(health_file, str) and isinstance(health_sha, str)
                and re.fullmatch(r"[0-9a-f]{64}", health_sha), "invalid sealed health witness", "failed")
        try:
            witness = Path(health_file).resolve()
            if witness.parent != Path(job["host_expected"]).resolve().parent:
                raise ValueError("health witness is not in the job directory")
            health = check_health(images, witness, health_sha, host)
        except (OSError, ValueError, TypeError, KeyError) as invalid:
            raise Verdict("failed", "invalid sealed health witness or captured health evidence") from invalid
        output["health_visual"] = health
        require(health["status"] != "failed", health.get("reason"), "failed")
        require(health["status"] == "verified", health.get("reason"))
    else:
        output["health_visual"] = {"status": "unverified", "reason": "legacy job lacks authoritative health witness"}

    expected = (host["team_points"], int(host["terminal_seconds"]))
    actual = (terminal["team_points"], terminal["seconds"])
    prior = (carrier_board["team_points"], carrier_board["seconds"])
    require(expected != prior, "generated and carrier visual terminal identities coincide")
    require(actual == expected, "native result matches the carrier" if actual == prior
            else "readable native result differs from typed generated result", "failed")

    rows = terminal["rows"]
    require(all(None not in row for team in rows for row in team), "unreadable individual score or equipment slot")
    expected_rows = [Counter(), Counter()]
    for hero in host["actors"]:
        require(hero["team"] in (1, 2) and hero["points"] == int(hero["points"]),
                "unsupported typed hero data", "failed")
        expected_rows[hero["team"] - 1][(hero["points"], len(hero["equipment"]))] += 1
    require(all(sum(team.values()) == 3 for team in expected_rows), "invalid six-seat host roster", "failed")
    equipment_matches = [Counter(map(tuple, team)) for team in rows] == expected_rows
    output["roster_check"] = ("per_team_unordered_score_equipment_pairs_matched" if equipment_matches
                              else "per_team_score_equipment_mismatch")
    output["hero_names"] = "unverified"
    clocks = with_clock(images, actual[1])
    require(clocks, "could not establish start-to-end native replay HUD clock progression")
    output["replay_clock_samples"] = clocks

    output["process"] = process_evidence(result, directory, frames)
    access, restored = replay_access_evidence(result, directory, digest, carrier, job["room"],
                                    output["process"], chunk_count, host["terminal_tick"])
    require("Native filenames contained verified imported bytes at mount." in access,
            "mounted filename digest evidence missing")
    matches = re.findall(r"\b(\d+) chunks? opened, (\d+) accessed\.", access)
    require(matches == [(str(chunk_count), str(chunk_count))], "chunk open/access counts are missing or incomplete")
    require("First open chunk 0 at +" in access and "First access chunk 0 at +" in access,
            "native archive was not observed reading its first chunk")
    require(restored, "original recording restoration unconfirmed")
    output.update(chunks_verified=chunk_count, restoration="verified")
    require(equipment_matches, "one or more teams' individual score/equipment pairs differ from the host", "failed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--job", required=True, type=Path)
    args = parser.parse_args()
    job = read(args.job)
    output = {"version": 1, "room": job.get("room"), "status": "inconclusive"}
    try:
        validate(job, output)
    except Verdict as verdict:
        output.update(status=verdict.status, reason=str(verdict))
    except (OSError, ValueError, KeyError, TypeError, OverflowError, BadZipFile, ElementTree.ParseError) as error:
        output["reason"] = f"missing or unreadable evidence: {error}"
    else:
        output["status"] = "accepted"
    with Path(job["acceptance"]).open("x", encoding="utf-8") as handle:
        json.dump(output, handle, indent=2)
        handle.write("\n")
    print(f"{output['status']}: {output.get('reason', job['room'])}")
    return 0 if output["status"] == "accepted" else 1 if output["status"] == "failed" else 2


if __name__ == "__main__":
    sys.exit(main())
