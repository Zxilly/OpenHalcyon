# Alpha Blitz candidate replay

The standalone example advances a production World from a checked roster and a scheduled semantic plan. It uses the builtin standard Blitz map and emits complete local motion and combat evidence. The opponent and teammate controllers use local AI. Source difficulty, talents, paths and inputs that the recording did not capture remain unknown.

## Run a public smoke fixture

From the repository root, run:

    cargo run --locked --quiet -p halcyon-sim --example alpha_blitz_replay -- scripts/replay_alpha_blitz/sample/plan.tsv 0 31 scripts/replay_alpha_blitz/sample/roster.tsv > alpha-smoke.tsv
    python scripts/replay_alpha_blitz/trace_to_jsonl.py alpha-smoke.tsv 0 alpha-smoke-run
    python -m unittest discover -s scripts/replay_alpha_blitz -p "test_*.py"

The smoke test runs the same move-and-attack plan twice and compares all captured events, ticks and the final state digest.

## Run authorized ordered replay evidence

Set `<postprocess>` to a completed ordered stock replay export containing `status.json` and `ordered/events.jsonl`. The source must be self-Alpha in the first blue slot of Blitz Solo Bots and have three uniquely identified heroes per side. Prepare the roster from the original scene registrations:

    python scripts/replay_alpha_blitz/prepare_roster.py <postprocess>/ordered/events.jsonl <postprocess>/status.json <candidate>
    cargo run --locked --quiet -p halcyon-sim --example alpha_blitz_replay -- <plan.tsv> <StartMatch-seconds> <terminal-seconds> <candidate>/roster.tsv > <candidate>/trace.tsv
    python scripts/replay_alpha_blitz/trace_to_jsonl.py <candidate>/trace.tsv <StartMatch-seconds> <candidate>/run --postprocess-status <postprocess>/status.json

The plan uses five tab-separated columns: recording seconds, source sequence, action, first operand, second operand. Preserve empty fields. Sort by recording seconds and source sequence. The normal examples are `move_to` with X and Z, `learn` with A/B/C, `buy` with item template, and `attempt_basic_attack` with `enemy:<template>` or `neutral:<template>:<anchor-x>:<anchor-z>:<member-ordinal>:1:<spawn-x>:<spawn-z>`. A previously extracted Alpha-specific semantic plan can be used directly. Only submit observed and independently bound actions. Raw S2C destinations and playback effects can provide candidates without independently recovering the original C2S commands.

`trace_to_jsonl.py` produces `dispatch.jsonl`, `combat.jsonl`, `all-motion-ticks.jsonl`, `neutral-bindings.jsonl` and `local-semantic-run.json`. Pass these and the original ordered replay to the [alignment auditor](../audit_replay_alignment.py). Its case mapping must map actors to verified roles across the two sources. A local motion epoch changes on own cast, death, respawn or recall to keep interpolation within a continuous interval. The recorded Alpha target on a cast is the actual local World entity target when available. When the local match ends early, later scheduled actions appear as skipped and the motion stream stops at the actual terminal tick.

The optional fifth driver argument is a world tick deadline for witnessed friendly purchases. Add only `buy_ally` rows with verified item template and local ally seat index 1 or 2. `ally_receipts.py` can extract source purchase witnesses from corresponding gold debit and item grant packets. The driver defers autonomous shopping only for seats with these witnesses and only until the deadline. It attempts the same normal World shop transaction and records rejections without granting raw inventory or extra gold.

An optional talent-only comparison starts with an existing plan and a completed ordered export:

    python scripts/replay_alpha_blitz/opening_talents.py <postprocess> <base-plan.tsv> <talent-plan.tsv>

Run the same World example twice with identical positional arguments except for the plan. The extractor adds only live opening equips with a matching same-actor permanent buff receipt, across both teams, and writes the paired source sequences and both plan hashes to `<talent-plan.talents.json>`. The World driver checks the source buff against the published talent definition for the exact hero and slot before equipping it. Ordinary plans and the source-time comparison remain unchanged.

The bounded route scenario also accepts `move_ally` with `x:z` and ally seat, followed by `release_ally` with ally seat. Use `ally_opening_paths.py` to obtain witnessed route candidates. This scenario requires a live observed route before 20 recording seconds and a first own ability witness within 45 seconds for a seat to qualify. In the simulation the seat follows its recorded path candidates from its original spawn until the handoff, then resumes normal local AI. Missing route evidence leaves that seat under local AI.

The driver also writes both-side Blitz score deltas, actor identity, substantive deaths, camp and wave spawns, and terminal events in the raw trace. The converter stores them in `match-objectives.jsonl`. Team numbers in the World trace are zero-based and event ordinals preserve ordering within a tick.

Append `--trace-damage-until-tick <tick>` to include World damage events from all actors through that inclusive tick. The converter includes the ordered source, target, amount and target HP after impact in `match-objectives.jsonl`. This option only adds observations. Both named options follow the positional arguments and can appear in either order. Each may appear once.

To investigate the local natural result separately from the recorded window, append `--until-end 420` after the optional inventory deadline. The bound is in World seconds and must cover the existing source window. The source terminal argument stays unchanged. All planned commands are constrained to the source window. The trace records the World score at that cutoff and, if reached, a distinct natural local terminal reason. Behavior in the added interval is local continuation without new replay inputs.
