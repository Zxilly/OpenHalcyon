"""Build an opt-in Alpha Blitz plan with directly witnessed opening talent equips."""
import argparse
import hashlib
import json
from pathlib import Path
import struct

from prepare_roster import extract_roster


OPENING_SECONDS = 25.0
EQUIP_TALENT = "0x0481"
APPLY_BUFF_EXTENDED = "0x043F"


def extract(ordered, roster):
    rows = [json.loads(line) for line in ordered.read_text(encoding="utf-8").splitlines()]
    starts = [row["seconds"] for row in rows if row["name"] == "StartMatch"]
    if len(starts) != 1:
        raise ValueError("expected exactly one StartMatch")
    start = starts[0]
    seats = {hero["actor"]: (index, hero["template"]) for index, hero in enumerate(roster)}
    opening = {}
    accepted = []
    omitted = []
    for index, row in enumerate(rows[:-1]):
        now = row["seconds"]
        boundary = opening.setdefault(row["chunk"], now)
        if not start <= now < start + OPENING_SECONDS or row["opcode"] != EQUIP_TALENT:
            continue
        if row["chunk"] != 0 and now == boundary:
            continue
        body = bytes.fromhex(row["body_hex"])
        if len(body) != 6:
            raise ValueError(f"invalid equipped talent at #{row['sequence']}")
        actor, selection, level = struct.unpack(">IBB", body)
        if actor not in seats or selection not in (0, 1, 2) or level == 0:
            continue
        receipt = rows[index + 1]
        buff = bytes.fromhex(receipt["body_hex"])
        paired = (
            receipt["opcode"] == APPLY_BUFF_EXTENDED
            and receipt["chunk"] == row["chunk"]
            and receipt["seconds"] == now
            and len(buff) >= 16
            and struct.unpack_from(">IIH", buff) == (actor, actor, 0xBC00)
        )
        if not paired:
            omitted.append(row["sequence"])
            continue
        seat, template = seats[actor]
        accepted.append(dict(sequence=row["sequence"], buff_sequence=receipt["sequence"],
                             seconds=now, actor=actor, template=template, seat=seat,
                             selection=selection, level=level,
                             buff=struct.unpack_from(">H", buff, 14)[0]))
    return accepted, omitted


def write_plan_bundle(output_plan, output, receipt):
    report_path = output_plan.with_suffix(".talents.json")
    if output_plan == report_path:
        raise ValueError("plan and receipt paths must be different")
    output_plan.parent.mkdir(parents=True, exist_ok=True)
    created = []
    try:
        with output_plan.open("xb") as plan_file:
            created.append(output_plan)
            with report_path.open("x", encoding="utf-8") as report:
                created.append(report_path)
                plan_file.write(output)
                json.dump(receipt, report, indent=2)
                report.write("\n")
    except BaseException:
        for path in reversed(created):
            path.unlink()
        raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("postprocess", type=Path)
    parser.add_argument("base_plan", type=Path)
    parser.add_argument("output_plan", type=Path)
    args = parser.parse_args()
    ordered = args.postprocess / "ordered" / "events.jsonl"
    status = json.loads((args.postprocess / "status.json").read_text(encoding="utf-8"))
    equips, omitted = extract(ordered, extract_roster(ordered, status))
    raw = args.base_plan.read_bytes()
    rows = [line.split("\t") for line in raw.decode("utf-8").splitlines()]
    if any(len(row) != 5 or row[2] == "equip_observed_talent" for row in rows):
        raise ValueError("expected an unmodified, five-column base plan")
    rows.extend([str(equip["seconds"]), str(equip["sequence"]), "equip_observed_talent",
                 f'{equip["seat"]}:{equip["selection"]}:{equip["buff"]}', str(equip["level"])]
                for equip in equips)
    rows.sort(key=lambda row: (float(row[0]), int(row[1])))
    output = ("\n".join("\t".join(row) for row in rows) + "\n").encode("utf-8")
    write_plan_bundle(args.output_plan, output, dict(
        match_uuid=status["match_uuid"], source=str(ordered.resolve()),
        base_plan_sha256=hashlib.sha256(raw).hexdigest(),
        output_plan_sha256=hashlib.sha256(output).hexdigest(),
        equip_candidates=equips, unpaired_equip_sequences=omitted,
    ))


if __name__ == "__main__":
    main()
