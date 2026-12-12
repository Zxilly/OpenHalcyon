"""Compare local Windows and Android standalone CFF0 files against the Android index.

The index's md5 column identifies a resource. SHA-256 covers the whole file.
Chunk comparisons use only ordered tags, offsets and lengths. Template IDs and
hero associations are Android annotations. Even equal files cannot establish
network layouts or prove that a client uses a particular action.
"""

import argparse
from collections import Counter, defaultdict
from dataclasses import dataclass
from enum import Enum
import hashlib
import json
import os
from pathlib import Path
import struct
import sys


ASSETS = Path(__file__).resolve().parents[1] / "crates/data/assets"
# Magic, file size, version, flags, reserved word and first chunk offset.
CFF_HEADER = struct.Struct("<4s3I4xI")
CHUNK_HEADER = struct.Struct("<4sI")


class Status(str, Enum):
    IDENTICAL = "identical"
    DIFFERENT = "different"
    MISSING = "missing"
    DUPLICATE = "duplicate"
    INVALID = "invalid"


class Layout(str, Enum):
    SAME = "same"
    DIFFERENT_RANGES = "different_ranges"
    DIFFERENT_TAGS = "different_tags"
    UNAVAILABLE = "unavailable"


@dataclass(frozen=True)
class Reference:
    key: str
    name: str
    templates: tuple[int, ...]
    playable_hero: bool
    related_hero: str | None


@dataclass(frozen=True)
class Chunk:
    tag: str
    offset: int
    size: int


@dataclass(frozen=True)
class FileEvidence:
    path: str
    size: int
    sha256: str
    valid_header: bool
    version: int | None
    flags: int | None
    chunks: list[Chunk] | None


@dataclass(frozen=True)
class Comparison:
    reference: Reference
    windows: list[FileEvidence]
    android: list[FileEvidence]
    status: Status
    chunk_layout: Layout


@dataclass(frozen=True)
class Report:
    indexed: int
    by_status: Counter
    playable_heroes: Counter
    related_definitions: Counter
    chunk_layouts: Counter
    size_differences: list[str]
    files: list[Comparison]


def references():
    def load(asset):
        return json.loads((ASSETS / asset).read_text(encoding="utf-8-sig"))

    heroes = {
        u["entity_type_id"] for u in load("extra/units_full.json") if u["is_hero"]
    }
    catalog = set(load("delivery/catalog.json"))
    manifest = load("delivery/entity_manifest.json")
    # A sibling definition may be a mine, a warning indicator or another form.
    # Sharing the directory alone does not establish its runtime behavior.
    directories = {
        m["path"].rsplit("/", 1)[0]: m["name"].strip("*")
        for m in manifest
        if m["entity_type_id"] in heroes and m["name"] in catalog
    }
    templates = defaultdict(list)
    related = {}
    for entry in manifest:
        name = entry["name"].strip("*")
        templates[name].append(entry["entity_type_id"])
        owner = directories.get(entry["path"].rsplit("/", 1)[0])
        if owner and name != owner:
            related[name] = owner
    playable = set(directories.values())
    index = {}
    for row in load("extra/cff0_complete_index.json"):
        key = row["md5"].upper()
        if key in index:
            raise ValueError(f"duplicate CFF0 index key {key}")
        (name,) = row["names"]
        index[key] = Reference(
            key, name, tuple(templates[name]), name in playable, related.get(name)
        )
    return index


def read_chunks(stream, offset, size):
    # A chunk's declared size includes its header. Revisions can repeat tags.
    chunks = []
    while offset < size:
        stream.seek(offset)
        header = stream.read(CHUNK_HEADER.size)
        if len(header) != CHUNK_HEADER.size:
            return None
        tag, length = CHUNK_HEADER.unpack(header)
        if length < CHUNK_HEADER.size or offset + length > size or not tag.isascii():
            return None
        chunks.append(Chunk(tag.decode("ascii"), offset, length))
        offset += length
    return chunks or None


def inspect_file(root, path):
    digest = hashlib.sha256()
    valid = False
    version = flags = chunks = None
    with path.open("rb") as stream:
        header = stream.read(CFF_HEADER.size)
        digest.update(header)
        size = len(header)
        while block := stream.read(1024 * 1024):
            size += len(block)
            digest.update(block)
        if len(header) == CFF_HEADER.size:
            magic, declared, version, flags, offset = CFF_HEADER.unpack(header)
            valid = (
                magic == b"CFF0"
                and declared == size
                and CFF_HEADER.size <= offset < size
            )
            if valid:
                chunks = read_chunks(stream, offset, size)
    return FileEvidence(
        path.relative_to(root).as_posix(),
        size,
        digest.hexdigest(),
        valid,
        version,
        flags,
        chunks,
    )


def discover(root, index):
    def fail(error):
        raise error

    # Folder layouts and filename case can differ. Retain every candidate so a
    # second copy cannot silently mask a mismatch in the selected installation.
    files = defaultdict(list)
    for folder, _, names in os.walk(root, onerror=fail):
        for name in names:
            key = name.upper().removesuffix(".CFF0")
            if key in index:
                path = Path(folder) / name
                if not path.is_file() or not path.resolve().is_relative_to(root):
                    raise ValueError(f"invalid indexed file {path}")
                files[key].append(inspect_file(root, path))
    for matches in files.values():
        matches.sort(key=lambda item: item.path)
    return files


def classify(windows, android):
    if len(windows) > 1 or len(android) > 1:
        return Status.DUPLICATE, Layout.UNAVAILABLE
    if not windows or not android:
        return Status.MISSING, Layout.UNAVAILABLE
    left, right = windows[0], android[0]
    if not left.chunks or not right.chunks:
        return Status.INVALID, Layout.UNAVAILABLE
    if left.sha256 == right.sha256:
        return Status.IDENTICAL, Layout.SAME
    if left.chunks == right.chunks:
        return Status.DIFFERENT, Layout.SAME
    if [c.tag for c in left.chunks] == [c.tag for c in right.chunks]:
        return Status.DIFFERENT, Layout.DIFFERENT_RANGES
    return Status.DIFFERENT, Layout.DIFFERENT_TAGS


def compare(windows, android, index):
    left = discover(windows.resolve(strict=True), index)
    right = discover(android.resolve(strict=True), index)
    files = [
        Comparison(ref, left[key], right[key], *classify(left[key], right[key]))
        for key, ref in sorted(index.items())
    ]
    return Report(
        len(files),
        Counter(f.status for f in files),
        Counter(f.status for f in files if f.reference.playable_hero),
        Counter(f.status for f in files if f.reference.related_hero),
        Counter(f.chunk_layout for f in files),
        [
            f.reference.name
            for f in files
            if f.status == Status.DIFFERENT and f.windows[0].size != f.android[0].size
        ],
        files,
    )


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--windows", type=Path, required=True, help="Windows Data directory"
    )
    parser.add_argument(
        "--android", type=Path, required=True, help="Extracted Android OBB directory"
    )
    parser.add_argument("--output", type=Path, help="New JSON file (default stdout)")
    parser.add_argument(
        "--strict", action="store_true", help="Exit 1 unless all indexed files match"
    )
    args = parser.parse_args(argv)
    try:
        report = compare(args.windows, args.android, references())
        text = json.dumps(report, default=vars, indent=2)
        if args.output:
            with args.output.open("x", encoding="utf-8") as stream:
                print(text, file=stream)
        else:
            print(text)
    except (ValueError, OSError) as error:
        parser.error(str(error))
    return int(args.strict and report.by_status[Status.IDENTICAL] != report.indexed)


if __name__ == "__main__":
    sys.exit(main())
