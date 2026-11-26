# Six-seat Blitz protocol client

The Cargo example opens a normal Standard Blitz Pure match with six separate identities. Each identity authenticates separately and opens the scene through the chosen transport contract. The client accepts either an existing matchmaking descriptor or an isolated loopback room.

```powershell
cargo +1.100.0 run --locked -p halcyon-game --example six_seat_client -- --self-host --transport native-control --plan scripts/fixtures/six_seat_blitz_plan.json --output path/to/new-capture
cargo +1.100.0 run --locked -p halcyon-game --example six_seat_client -- --match path/to/match.json --transport native-control --plan scripts/fixtures/six_seat_blitz_plan.json --output path/to/new-capture
python scripts/audit_six_seat_observers.py path/to/new-capture/receipt.json --plan scripts/fixtures/six_seat_blitz_plan.json --output path/to/new-audit.json
```

In `--self-host` mode, OpenHalcyon reserves a loopback room. Select `--transport native-control` to use the same single-stream path as the public capture. The self-host default exercises the existing OpenHalcyon data-channel path after the six draft locks. For a descriptor from a separate OpenHalcyon server, select `--transport openhalcyon-dual`. The `--match` default `native-control` keeps the six original draft sockets and waits for their native loading frames before issuing the paired scene request and owner confirmation. It uses the decoded draft countdown and observes all six roster locks. `--resume-draft` only continues the same native assignment if the roster confirms all six expected heroes already locked.

Pass `--self-host-match-id UUID` to reuse a loopback match's simulation seed in a fresh capture directory. The host derives the seed from the lower 64 bits of this UUID. Client identities are still fresh, and TCP arrivals can fall on different simulation ticks.

Use only rooms and accounts designated for the test. The match descriptor has version 1, mode `blitz_pvp_pure`, a `match_id` UUID, an `address` supplied by matchmaking, and six `seats` objects with a distinct `player_id` each. The bundled plan pins three seats per side with `team: 0` for west and `team: 1` for east. The client reads the server's native draft team and actor ID for each identity, then assigns the specified heroes and inputs by team and actor order. The world roster must confirm the same identity, actor, team, and hero. With team assignments omitted from all plan rows, the plan matches descriptor array order.

The sample pins six heroes, moves everyone into the contested lane, requests paired opposing attacks, and asks Ringo to learn and use A. All three east-side players then vote to surrender through the ordinary game protocol. The client verifies a server position update for each move, attacks with releases and health impacts on both ends, and each receiver's roster and terminal frame. The independent checker can examine the other four receivers' observations and team visibility.

Each seat produces its own decoded payloads and input log. Control and game files are separate. The `game.down-ms.json` list is indexed by decoded S2C frame sequence. The `game.up.json` log carries the actual send completion timestamp and the planned millisecond for scripted moves, attacks, abilities and votes. Both use the capture origin documented in the receipt. Script time begins at `action_origin_capture_ms` after all six ready confirmations. In native-control mode, the client also waits for all six observers to receive `StartMatch` before starting the script. It is a local scheduling clock. Compare the server's own clock frames where exact World time matters. Network and host scheduling may shift received frame times between runs. The client has no graphical renderer.

The program writes `receipt.json` only after confirming the six terminal frames. When a live TCP call or check fails, partial game/control logs are still written and the program exits unsuccessfully. The host's ordinary VGR recorder writes a separate seat-zero replay in self-host mode. The CLI checks that its last chunk decodes through the matching terminal frame before publishing the receipt and records its exact World tick. A last chunk shorter than ten seconds keeps the recorder's .partial filename even when it contains the complete match ending. The six socket transcripts preserve all six receiver perspectives.

## Compare two servers

Run the same plan through the same CLI and produce an independent observer audit for each capture. Use Standard Blitz Pure on both servers. The plan SHA256, the actual draft teams, the initial and planned positions, and the actor role bindings establish which actions are comparable. The comparison uses plan seat numbers as roles and ignores room and actor IDs when matching actions and health impacts. It compares what each of the six clients received.

```powershell
python scripts/compare_six_seat_captures.py --left left/receipt.json --left-audit left/audit.json --right right/receipt.json --right-audit right/audit.json --output comparison.json
```

The report includes the first observed sequence difference and the actual send offsets for both runs. Simultaneous script deadlines can still produce different socket order and receive times. Inspect the reported timing before attributing an ordering difference to gameplay. Missing score or timing evidence is listed explicitly. The comparison covers wire behavior. Native animation, pixel output and exact cross-server tick alignment require independent evidence.

## Compare two completed six-seat captures

Run the independent wire check with the matching protocol profile. Use
`public_ce` for a stock CE recording and the default `local` for a self-hosted
recording. Both profiles validate the scripted input, exact actor seat binding
and the final result. Stock broadcasts a scene owner roster, so the stock check
requires the correct outgoing owner declaration as well. Open surrender boards
stay private. The final board in the verified native-control Blitz Pure flow
reaches both teams.

```powershell
python scripts/audit_six_seat_observers.py public/receipt.json --profile public_ce --plan scripts/fixtures/six_seat_blitz_plan.json --output public-audit.json
python scripts/audit_six_seat_observers.py local/receipt.json --plan scripts/fixtures/six_seat_blitz_plan.json --output local-audit.json
python scripts/compare_public_blitz_capture.py --public public --local local --plan scripts/fixtures/six_seat_blitz_plan.json --output comparison.json
```

The comparison aligns observer streams by action plan seat and verifies the plan
hash from both receipts. It retains native roster seats and actor IDs, packet
sequence, host receive time, visible scores, and terminal evidence. The host
clock does not measure server processing time. Damage in the same source/target
window can include overlapping attacks. The wire check reports public opponent
moves without an independently bound visibility state separately from a verified
hidden movement disclosure. Native graphical output remains outside this capture.

To compare health and death across any number of captures of the same plan, run
the six-seat health ledger.

```powershell
python scripts/compare_six_seat_health.py --plan scripts/fixtures/six_seat_blitz_plan.json --output health-ledgers.json public local
```

The ledger projects HP independently on each observer's stream and records the
frames witnessing each death. A missing HP update can leave that viewer's
projection incomplete. Tracked projectile slots resolve against the actor
declarations on the same stream. Health impacts contain no projectile ID, so
overlapping shots can make individual attribution ambiguous.

Use `compare_six_seat_lane.py` to align Standard Blitz lane minions by wave,
team, and order of birth. The report keeps target commitments, damage, and
confirmed deaths as distinct packet evidence.

```powershell
python scripts/compare_six_seat_lane.py --plan scripts/fixtures/six_seat_blitz_plan.json --output lane-timelines.json public local
```

For a controlled input variant, pass `--capture-plan CAPTURE_PATH=PLAN_FILE`
alongside the variant capture directory. Each receipt must match its supplied
plan hash. Target choices and projectile slots are tracked on each observer's
own stream, so a missing frame leaves an evidence gap.
