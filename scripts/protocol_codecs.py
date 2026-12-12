"""Pass complete gameplay records to the production Rust codecs in one batch per stream."""

from array import array
from collections import Counter
import json
from pathlib import Path
import shutil
import struct
import subprocess
from typing import NamedTuple

from record_protocol_suite import ROOT

FRAME = struct.Struct(">HH")


class Row(NamedTuple):
    recording: str
    opcode: str
    width: int
    records: int
    short_previews: int
    rebuilt: int
    rebuilt_bytes: int
    decoded_only: int
    opaque: int
    failed: int
    first_record: int | str
    stage: str


HEADER = Row._fields


def build(directory, *, reference_only=False):
    examples = {"codec_matrix"}
    if not reference_only:
        examples.add("campaign_replay_check")
    command = [
        "cargo",
        "+1.100.0",
        "build",
        "--locked",
        "-p",
        "halcyon-protocol",
        "--message-format=json-render-diagnostics",
    ]
    for name in sorted(examples):
        command.extend(("--example", name))
    binaries = {}
    for line in subprocess.check_output(command, cwd=ROOT).splitlines():
        entry = json.loads(line)
        if entry["reason"] != "compiler-artifact" or not entry.get("executable"):
            continue
        target = entry["target"]
        if target["name"] in examples and "example" in target["kind"]:
            path = Path(entry["executable"])
            binaries[target["name"]] = shutil.copy2(path, directory / path.name)
    if binaries.keys() != examples:
        raise ValueError("missing protocol examples")
    return binaries


class Batch:
    def __init__(self):
        self.data = bytearray()
        self.indices = array("Q")
        self.complete = Counter()
        self.short = Counter()

    def push(self, index, op, size, body):
        if len(body) + 2 < size:
            self.short[op, size] += 1
            return
        if len(body) + 2 != size or size > 0xFFFF:
            raise ValueError(f"inconsistent frame at record {index}")
        self.indices.append(index)
        self.complete[op, size] += 1
        self.data.extend(FRAME.pack(size, op))
        self.data.extend(body)

    def inspect(self, executable, label):
        output = subprocess.check_output([executable], input=self.data)
        return self.rows(label, json.loads(output))

    def rows(self, label, results):
        pending = dict(self.complete)
        layouts = {}
        for row in results:
            op, size = key = row["opcode"], row["width"]
            count = pending.pop(key, None)
            numbers = [
                row[k] for k in ("rebuilt", "decoded_only", "opaque", "failures")
            ]
            used = row["rebuilt_bytes"]
            if (
                any(type(n) is not int or n < 0 for n in numbers)
                or sum(numbers) != count
                or not 0 <= used <= (size - 2) * numbers[0]
            ):
                raise ValueError(f"codec counts disagree for {op:04X}/{size}")
            first = row["first_failure"]
            stage = index = ""
            if numbers[-1]:
                if not first or not 0 <= first["ordinal"] < len(self.indices):
                    raise ValueError("invalid codec failure location")
                stage = first["stage"]
                index = self.indices[first["ordinal"]]
            elif first is not None:
                raise ValueError("unexpected codec failure location")
            layouts[key] = (numbers[0], used, *numbers[1:], index, stage)
        if pending:
            raise ValueError("missing codec layouts")
        rows = []
        for op, size in sorted(self.complete.keys() | self.short.keys()):
            key = op, size
            result = layouts.get(key, (0, 0, 0, 0, 0, "", ""))
            rows.append(
                Row(
                    label,
                    f"{op:04X}",
                    size,
                    self.complete[key] + self.short[key],
                    self.short[key],
                    *result,
                )
            )
        return rows
