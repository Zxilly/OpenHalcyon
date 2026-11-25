# Offline replay alignment gate

Use Python 3.10 or later. Run the gate against local observations and a separate, freely advancing simulation.
The checked-in smoke suite uses fabricated actor IDs and motion.

```sh
python scripts/audit_replay_alignment.py scripts/fixtures/replay_alignment/suite.json --output smoke-alignment.json
python -m unittest discover -s scripts -p test_audit_replay_alignment.py
```

The exit status is 0 when every match passes, 1 on a failed gate, and 2 for invalid input.
An invalid case in a batch has an `input_error` entry alongside reports for other cases.
The report records the policy applied, coverage, individual position samples, matched, missing and extra events, and unresolved evidence. It preserves the first difference and first excessive position error.

## Existing local replay exports

For verified Alpha Blitz Solo Bots cases, build a suite from the ordered recording output and the World replay run directory. Each World run provides its roster, role binding evidence, `run/all-motion-ticks.jsonl`, and `run/combat.jsonl`. The generator reads those artifacts directly, including the output of the [standalone replay driver](../scripts/replay_alpha_blitz/README.md). A single invocation accepts multiple pairs. Pass a specific child trace directory such as `source-time-run` when the World run contains several scenarios.

```sh
python scripts/build_alpha_replay_alignment_suite.py --pair observed-a world-a --pair observed-b world-b --position-limit 1.0 --max-position-step 1.25 --output suite.json
python scripts/audit_replay_alignment.py suite.json --output alignment.json
```

The Alpha preset scopes events to observed basic attacks and known A/B/C releases. It binds heroes by explicit roster seat and binds supported neutral targets using first-wave birth ticks, template and birth position, with camp and member roles established by explicit World metadata. Older reports support the two western-camp roles with position evidence. Unresolved targets or release selectors remain visible in the unknown count. A World trace that omits a B release target cannot earn a strict B match. Other combat effects stay outside this preset's scope.

## Blitz score timeline and match result

Extract the time-ordered score and EndMatch evidence from a directory of complete numbered VGR chunks. Repeat `--reference` for multiple recordings. The command also accepts verified ordered replay exports and needs only local files.

```sh
python scripts/audit_blitz_score.py --reference native-vgr-a --reference native-vgr-b --output scores.json
python scripts/audit_blitz_score.py --pair observed-a world-a --pair observed-b world-b --output score-comparison.json
python -m unittest discover -s scripts -p test_audit_blitz_score.py
```

The paired audit consumes each World run's `match-objectives.jsonl` and `local-semantic-run.json`. It uses the original StartMatch clock. Score changes default to one 20 Hz tick of tolerance. An EndMatch frame can use the same 50 ms tolerance against another EndMatch frame. For a World gameplay verdict, the audit retains its observed difference from the native EndMatch frame and checks the observational window from the last live score to the first visible settlement marker. Bounds use publication times on the recording clock. Score and settlement may be batched or published after the internal verdict, whose exact tick is unavailable. A verdict outside this window fails the observed-window check. A verdict inside it still leaves the exact timing uncovered. Missing or conflicting bounds leave timing uncovered unless a remaining bound independently excludes the verdict.

Winner, final score, and independently identified termination cause are checked separately. The opening-lane check compares the first four births per side in team and template order. Its `--opening-lane-tolerance` defaults to 0.5 s to allow for the recorded spawn batches' timing granularity. The first observed score discrepancy alone cannot identify its cause.

Exit code `0` means reference extraction succeeded or all comparisons passed, `1` means a discrepancy or uncovered terminal evidence blocked comparison, and `2` means invalid input or output could not be written. Choose an unused output path.

## Local six-seat wire verification

Run the fixed six-seat fixture against the production localhost game transport. Its receipt links each observer to independently recorded outgoing commands and incoming frames. Use `--match` and a platform reservation descriptor for the [full platform path](six-seat-client.md).

```sh
cargo run --locked -p halcyon-game --example six_seat_client -- --self-host --plan scripts/fixtures/six_seat_blitz_plan.json --output <capture>
python scripts/audit_six_seat_observers.py <capture>/receipt.json --plan scripts/fixtures/six_seat_blitz_plan.json --output <capture>/observer-audit.json
```

The auditor checks the bound scene owner, exact plan commands, each seat’s movement and position progress, hidden opponent route isolation, and the terminal winner and roster. The fixed combat fixture checks the ordinary attack playback and weapon hits for linked actors, as well as Ringo's targeted cast and the accompanying crystal impact. For the surrender fixture, the three voting seats must receive the private vote board. The report includes per-view health inputs and an HP projection anchored to the own hero declaration. Native rendered frames require a separate capture. Exit `1` indicates a failed observer check and `2` indicates an invalid capture.

## Suite and record contract

- A suite contains a `matches` list. Each case has a unique `id`, an inclusive `window_seconds`, a `reference`, a `candidate`, and a `policy`. File paths resolve relative to the suite.
- Each stream declares `position_provenance` as `observed` for reference or `free_prediction` for candidate. Keep position corrections and tested reference anchors out of the candidate's simulation. The provenance label records the producer's claim.
- Each stream maps its actor IDs to unique `role`, `template` and `team` values. The IDs are local to one stream. The same role must have the same template and team in both streams. Template equality alone does not establish a shared actor.
- `normalized` reads a JSONL `file` and subtracts the declared `clock_origin_seconds`. Each row has `sequence`, `seconds`, `actor`, and `kind`. A position uses `kind: "position"`, `xz` and a continuity `segment`. An event can carry `target`, `variant` or an `unknown_reason`.
- `ordered_vgr` reads a local ordered replay JSONL `file` and uses its unique StartMatch marker. It requires a `subject` and selector rules such as `"0x0415/9": {"kind": "basic", "target_required": true}`. It consumes complete position observations and discards chunk-opening event snapshots. Destination and dash-goal packets are outside the position sample set.
- `world_trace` reads `positions` and `events` JSONL, with `ticks_per_second` and `subject`. The position export carries `tick`, `self_xz`, `epoch` and `alive`. Event rules can declare `target_required` and `target_field` to bind a released action's actual target. The exporter identifies scope and whether a target was available.
- The policy requires `position_limit` and `max_position_step_units` in planar world units, plus `min_position_pairs_by_role` and `min_event_matches_by_kind`. At least one coverage gate must be declared. The optional `event_tolerance_seconds` defaults to one 20 Hz tick, and `max_position_gap_seconds` defaults to 1.5 ticks. `max_missing_positions`, `max_missing_events`, `max_extra_events` `max_reordered_events` and `max_unknown` default to zero.

The gate never fits a time shift. A comparison uses the two declared clock origins. A position scores against an exact sample or interpolation within a continuous candidate segment and both configured gap and step limits. A missing segment permits exact samples only. A candidate explicitly marked dead cannot score a live source position, including at an exact tick. Dead source anchors are tracked as out of scope and only live comparisons fulfill position coverage. A discontinuity, gap, conflicting sample, or timestamp outside the candidate coverage stays unscored and is counted as missing.

Events are paired one-to-one in chronological order within the exact kind, actor role, target role and variant. A repeated candidate cannot fill two observed events. Matched events whose cross-key candidate order is reversed are counted separately. The report also includes nearest witnesses for unmatched events and a nearest-by-role-and-kind diagnostic for the first observation of each kind. Those diagnostics retain timing and target differences and confer no gate credit.

The Alpha preset reads dispatch receipts and the optional adjacent `input-plan.tsv` to identify reference effects reused as candidate inputs and earlier corroborated target selections. Original request timestamps are not established by a replay's output packets. The report keeps raw event counts and timing differences, plus a separate independent gate. For Alpha B, an actual output with the same bound target exactly six ticks after the accepted local dispatch is documented as playback-triggered windup. That diagnostic contributes neither a passing comparison nor an independent timing failure. Unknown target/source bindings still count against the gate.
