# Six-seat Blitz shadow traffic

Run a reference match using six owned QA seats on CE, then run the same commands against an isolated local host. The script verifies the six matchmaking responses, hero templates, teams, match UUID, plan digest and per-socket outbound gameplay before comparing results.

```powershell
cargo build --locked -p halcyon-game --example six_seat_client
python scripts/shadow_six_seat.py --bootstrap $ceBootstrap --sessions "$env:LOCALAPPDATA/halcyon-shadow.dpapi" --client target/debug/examples/six_seat_client.exe --plan scripts/fixtures/six_seat_blitz_plan.json --output E:/qa/shadow/run01
```

Use a new output directory for each run. Keep the matchmaking descriptor, socket traces and the Windows session store private. A recording can be replayed offline against subsequent server builds.

Add `--ai` to the public capture command to drive each seat with the built-in hero policy. This uses the fixture's heroes and team assignments. Each operator reads its own socket, tracks the team visibility row, and records its policy decisions and the requests actually sent. The candidate consumes `ai-plan.json` without invoking the policy. Supply that file as `--plan` for subsequent offline replays. The verifier compares the six decision journals, exported plan, and actual outbound packets. When the candidate ends early it reports the unsent suffix per seat.

The operator supports hero-targeted attacks, moves, learned skills, purchases, and the supported target, point and self-cast forms. The journal counts withheld intentions and unsupported observations. In particular, the operator cannot issue a stable replayable attack on a lane minion or jungle monster. Match score and a completed session alone cannot establish last-hit, farming or team-fight parity.

```powershell
python scripts/shadow_six_seat.py --reference E:/qa/shadow/run01/reference --client target/debug/examples/six_seat_client.exe --plan scripts/fixtures/six_seat_blitz_plan.json --output E:/qa/shadow/build02
python scripts/shadow_six_seat.py --reference E:/qa/shadow/run01/reference --candidate E:/qa/shadow/build02/candidate --plan scripts/fixtures/six_seat_blitz_plan.json --output E:/qa/shadow/check02 --fail-on-difference
```

In `comparison.json`, each seat is an independent observer. Look up the first differing ordinal by actor and event kind. Use each side's sequence number to find its original frame. A first difference can be a missing packet, an additional packet or a different value. Trace earlier inputs and state before assigning a gameplay cause. Receive times include buffering and transport latency. Scheduled input times and actual socket write offsets are distinct.

For a fog-of-war discrepancy, check `opening_heroes` first. A declared enemy can be hidden. Compare the initial eight visibility masks, then the actor's `visibility/0` through `visibility/7` transitions and buffs 61 and 66. Compare spawn stats at the same lifecycle stage. A first declaration late in the fight may carry bonuses that accumulated since the opponent spawned.

`one_sided_opcodes` gives counts and the first raw frame for each opcode present on only one side. `received_opcode_counts_reference_candidate` includes unprojected opcodes too. The socket drop trace and the final wire export must agree byte for byte. Both originate in the same client's decoded receive buffer. That check detects export inconsistencies but cannot measure network loss or prove equivalence for unparsed payloads.

For movement, inspect the three spawn movement-speed layers, subsequent stat-18 modifiers, movement destinations, position corrections, forced movement and stops. For combat, use both per-actor events and the ordered stream across actors. HP impacts retain the signed amount, school, flags and presentation word. Enemy visibility and packet arrival order are specific to each viewer. Unbound actors, incomplete minion waves and unprojected opcodes are counted separately. A clean comparison applies only to the projected events.

The supplied six-seat fixture is scripted. This mode tests the servers with identical decisions and does not evaluate the quality of a bot policy. Optional self-host clock calibration uses `--first-wave-at-ms` and `--input-delay-ms`. The public simulation seed and exact server-side receive ticks are unavailable.
