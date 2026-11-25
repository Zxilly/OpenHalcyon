#!/usr/bin/env python3
"""Bundle or verify a trusted, completed OpenHalcyon Blitz seat-zero replay."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory
from uuid import UUID
from zipfile import BadZipFile, ZIP_DEFLATED, ZipFile, ZipInfo

MANIFEST = "replay_manifest.json"
BUNDLE_MANIFEST = "replay.json"
BUNDLE_SUFFIX = ".ohreplay.zip"
MODES = {"blitz_bots_solo", "blitz_pvp_pure"}
MAX_CHUNKS = 64
MAX_CHUNK_BYTES = 8 * 1024 * 1024
MAX_TOTAL_BYTES = 64 * 1024 * 1024
MAX_MANIFEST_BYTES = 64 * 1024


def require(condition, message):
    if not condition:
        raise ValueError(message)


def canonical_uuid(value):
    parsed = UUID(value)
    require(not parsed.int == 0 and str(parsed) == value, "expected a canonical nonzero UUID")
    return value


def read_source(path, limit):
    require(path.is_file() and not path.is_symlink(), f"expected a regular source file: {path.name}")
    with path.open("rb") as file:
        data = file.read(limit + 1)
    require(0 < len(data) <= limit, f"source file size outside supported bounds: {path.name}")
    return data


def capture(room):
    room_id = canonical_uuid(room.name)
    require(room.is_dir() and not room.is_symlink(), "expected a recorded room directory")
    original_manifest = read_source(room / MANIFEST, MAX_MANIFEST_BYTES)
    manifest = json.loads(original_manifest)
    require(manifest["match_id"] == room_id and manifest["queue"] in MODES,
            "expected the selected Blitz room manifest")
    segments = sorted(room.glob("seat-0-*"))
    require(len(segments) == 1, "expected exactly one seat-zero recording segment")
    segment = segments[0]
    require(segment.is_dir() and not segment.is_symlink(), "expected a regular stream directory")
    match = re.fullmatch(r"seat-0-([1-9][0-9]*)-(.+)", segment.name)
    require(match is not None, "expected a positive seat-zero stream generation")
    stream_id = canonical_uuid(match[2])
    require(stream_id != room_id, "stream and match identities must differ")
    require(json.loads(read_source(segment / MANIFEST, MAX_MANIFEST_BYTES)) == manifest,
            "room and stream manifest differ")

    chunks = manifest["chunks"]
    require(1 <= len(chunks) <= MAX_CHUNKS and manifest["chunk_count"] == len(chunks),
            "chunk count outside supported bounds")
    require(manifest["total_bytes"] <= MAX_TOTAL_BYTES
            and sum(chunk["bytes"] for chunk in chunks) == manifest["total_bytes"],
            "chunk sizes differ from declared total or exceed supported bounds")
    payloads = {}
    total = 0
    for index, chunk in enumerate(chunks):
        name = f"{index:08}.vgr"
        if index == len(chunks) - 1 and chunk["complete"] is False:
            name += ".partial"
        else:
            require(chunk["complete"] is True, "only the terminal chunk may be partial")
        require(chunk["file_name"] == name and chunk["index"] == index, "invalid source chunk name")
        data = read_source(segment / name, MAX_CHUNK_BYTES)
        require(len(data) == chunk["bytes"], "chunk size differs from manifest")
        total += len(data)
        require(total <= MAX_TOTAL_BYTES, "source replay exceeds total size bound")
        payloads[name] = data
    return room_id, stream_id, segment.name, original_manifest, read_source(segment / "header.vgr", 1024), payloads


def validated_source(room, toolchain):
    room_id, stream_id, segment_name, manifest, header, payloads = capture(room)
    # Validate the immutable source and emit a separately validated native view.
    with TemporaryDirectory(prefix="oh-native-replay-") as temporary:
        staged_room = Path(temporary) / room_id
        staged_segment = staged_room / segment_name
        staged_segment.mkdir(parents=True)
        for directory in (staged_room, staged_segment):
            (directory / MANIFEST).write_bytes(manifest)
        (staged_segment / "header.vgr").write_bytes(header)
        for name, data in payloads.items():
            (staged_segment / name).write_bytes(data)
        repository = Path(__file__).resolve().parents[1]
        continuous_room = Path(temporary) / "continuous" / room_id
        command = ["cargo", "+" + toolchain, "run", "--quiet", "--locked", "-p", "halcyon-protocol",
                   "--example", "campaign_replay_check", "--", "--continuous-output",
                   str(staged_room), str(continuous_room), segment_name]
        (checked,) = json.loads(subprocess.check_output(command, cwd=repository, text=True))
        _, _, _, _, _, payloads = capture(continuous_room)
    require(checked["generation"] == int(segment_name.split("-", 3)[2]) and checked["first_tick"] == 0,
            "expected a complete initial seat-zero stream")
    heroes = [{"hero": row["hero"], "team": row["team"] - 1} for row in checked["actors"]]
    require(len({row["hero"] for row in heroes}) == 6
            and all(re.fullmatch(r"[A-Za-z0-9_]{1,32}", row["hero"]) for row in heroes)
            and sorted(row["team"] for row in heroes) == [0, 0, 0, 1, 1, 1],
            "expected six distinct canonical Blitz heroes")
    numbered = {f"{index}.vgr": data for index, data in enumerate(payloads.values())}
    descriptors = [dict(index=index, name=name, size=len(data), sha256=hashlib.sha256(data).hexdigest())
                   for index, (name, data) in enumerate(numbered.items())]
    return dict(version=1, match_uuid=room_id, stream_uuid=stream_id, mode=checked["queue"], seat=0,
                terminal_tick=checked["terminal_tick"], team_points=checked["team_points"],
                winning_wire_team=checked["winning_wire_team"], heroes=heroes, chunks=descriptors), numbered


def check_bundle(path, metadata, payloads):
    with ZipFile(path) as archive:
        expected_sizes = {BUNDLE_MANIFEST: MAX_MANIFEST_BYTES,
                          **{name: len(data) for name, data in payloads.items()}}
        entries = archive.infolist()
        require(len(entries) == len(expected_sizes)
                and {entry.filename for entry in entries} == expected_sizes.keys(),
                "ZIP members differ from the export contract")
        for entry in entries:
            require(0 < entry.file_size <= expected_sizes[entry.filename]
                    and not entry.is_dir() and not entry.flag_bits & 1,
                    "ZIP member has an unexpected size or encoding")
        require(json.loads(archive.read(BUNDLE_MANIFEST)) == metadata,
                "ZIP manifest differs from typed source evidence")
        for name, data in payloads.items():
            require(archive.read(name) == data, f"ZIP chunk bytes differ from validated native export: {name}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("operation", choices=("export", "verify"))
    parser.add_argument("room", type=Path, help="trusted seat-zero recording room directory")
    parser.add_argument("bundle", type=Path, help=".ohreplay.zip archive path")
    parser.add_argument("--toolchain", default="1.100.0")
    args = parser.parse_args()
    try:
        require(args.bundle.name.endswith(BUNDLE_SUFFIX), f"expected a {BUNDLE_SUFFIX} path")
        metadata, payloads = validated_source(args.room, args.toolchain)
        if args.operation == "export":
            with args.bundle.open("xb") as destination:
                with ZipFile(destination, "w", ZIP_DEFLATED) as archive:
                    archive.writestr(ZipInfo(BUNDLE_MANIFEST), json.dumps(metadata, indent=2) + "\n", ZIP_DEFLATED)
                    for name, data in payloads.items():
                        archive.writestr(ZipInfo(name), data, ZIP_DEFLATED)
        check_bundle(args.bundle, metadata, payloads)
    except (OSError, ValueError, TypeError, KeyError, BadZipFile, subprocess.CalledProcessError) as error:
        parser.exit(1, f"replay {args.operation} failed: {error}\n")
    print(json.dumps(metadata, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
