"""Normal, observed friendly purchase receipts for the bounded opening replay."""
import json
from pathlib import Path
import struct
import math
import sys


def extract(ordered, roster, until_seconds, include_opposing_first_seat=False):
    selected = (1, 2, 3) if include_opposing_first_seat else (1, 2)
    seats = {roster[seat]["actor"]: seat for seat in selected}
    pending = {}
    births = set()
    checkpoints = {}
    receipts = []
    with ordered.open(encoding="utf-8") as source:
        for line in source:
            row = json.loads(line)
            chunk, stamp, seq = row["chunk"], row["time_bits"], row["sequence"]
            if row["seconds"] >= until_seconds:
                break
            if chunk > 0 and checkpoints.setdefault(chunk, stamp) == stamp:
                continue
            body = bytes.fromhex(row["body_hex"])
            if len(body) not in (12, 14):
                continue
            actor, = struct.unpack_from(">I", body)
            if actor not in seats or any(body[12:]):
                continue
            if row["opcode"] == "0x041D":
                delta, resource, set_mode, flag_a, flag_b = struct.unpack_from(">fBBBB", body, 4)
                if (resource, set_mode, flag_a, flag_b) == (6, 0, 0, 0) and math.isfinite(delta) and delta < 0:
                    pending[actor] = chunk, stamp, seq, -delta
            elif row["opcode"] == "0x043D":
                template, instance = struct.unpack_from(">II", body, 4)
                if (actor, instance) in births:
                    continue
                births.add((actor, instance))
                debit = pending.pop(actor, None)
                if debit and debit[:2] == (chunk, stamp) and seq - debit[2] <= 12:
                    receipts.append(dict(action="buy_ally", template=template, observed_instance=instance,
                                         local_seat=seats[actor], source_actor=actor,
                                         purchase_witness=dict(debit_sequence=debit[2], gold_paid=debit[3]),
                                         evidence=dict(sequence=seq, seconds=row["seconds"], opcode=row["opcode"])))
    return receipts


if __name__ == "__main__":
    ordered, roster, until, output, *flags = sys.argv[1:]
    if flags not in ([], ["--opposing-first-seat"]):
        raise ValueError("unsupported purchase receipts selection")
    rows = extract(Path(ordered), json.loads(Path(roster).read_text(encoding="utf8")), float(until), bool(flags))
    with Path(output).open("x", encoding="utf-8") as stream:
        for row in rows:
            stream.write(json.dumps(row, allow_nan=False) + "\n")
