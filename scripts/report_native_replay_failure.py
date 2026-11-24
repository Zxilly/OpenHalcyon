"""Write a local handoff for a failed unattended replay job."""

import json
from pathlib import Path
import sys

if len(sys.argv) != 2:
    raise SystemExit("expected one persisted failure JSON path")
receipt = Path(sys.argv[1]).resolve(strict=True)
failure = json.loads(receipt.read_text(encoding="utf-8"))
if receipt.name != "failure.json" or failure.get("status") != "failed":
    raise SystemExit("expected an already persisted failed job")
print(
    "Native replay QA stopped.\n"
    f"Room: {failure['room']}\n"
    f"Seed: {failure.get('seed')}\n"
    f"Phase: {failure.get('phase', 'interrupted')}\n"
    f"Reason: {failure['reason']}\n"
    f"Read-only evidence location: {receipt.parent}\n"
    "Investigate the saved receipt, protocol evidence and first-party source. "
    "Keep the phone and failed recording untouched."
)
