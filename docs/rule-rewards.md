# Verifying rewards and match results

Follow a defeat from the first actor declaration through the last report.
Keep the finishing actor, the hero credited for the kill, the reward
recipients and the team that lost a structure separate. They can differ
on the same tick.

## Evidence and limits

| Source | What it establishes |
| --- | --- |
| Seven archived casual ARAL games, 00, 01, 02, 04, 06, 07 and 08 | One receiving stream per game, 35 turret deaths, 105 team payments, 29 defender countdowns, 41 guard decrements, five crystal losses and two surrenders |
| Original Solo Rise game `c65272bb` | Ten players, two turret finishes without hero credit and a surrender before a hero damages an armory or crystal |
| Eight complete `048D` bodies | 52 occupied slots, 76 unused slots, two teams per report and 1,612 structural bytes followed by two transport padding bytes |
| Short ARAL previews | Opcode order, original widths and up to 46 body bytes. The late report columns, structure team byte and exact simulation ticks cannot be checked here |
| Hosted ARAL recordings with `outcome-seats/` | The actual messages received by each of six simulated players in one run. This permits checks across fog and independent reconstruction from each player’s view |

The routine [protocol comparison](seeded-gameplay-qa.md#run-the-full-protocol-comparison)
uses three pinned ARAL previews and the original Solo recording. The
seven-game tower fixtures cover additional games. A receiver’s trace
does not establish what a hidden enemy saw on the original host.
Local games can have different winners, event counts and durations.

## Trace one tower loss

1. Read the team and slot from the opening and retain the self-sourced
   `043F/205` protection instance on each guarded structure. Check
   the [guard table](aral-tower-opening.md#tower-death-and-structure-stack-decrements)
   for the exact targets and handles.
2. Start at the tower’s `0430`. Its damage modifiers can unwind before
   the self-reveal `043E/61`. The next three `041D/6` records pay all
   attacking heroes in descending actor order, even dead ones. Slots
   5–7 pay each hero 300 gold. Slots 3–4 pay 100. There is no tower XP.
3. Refresh each dead defender’s `0433`, again in descending order. On
   a full hosted stream, add each remaining duration to its timestamp
   and compare the result with the original deadline. The tolerance is
   0.00025 seconds for floating-point rounding. Short previews can only
   establish a nonincreasing countdown.
4. In 31 cases the first `0447` follows immediately. In the other four,
   Ringo receives `043E/379` and three `041A` replacements, keys 8, 9
   and 10 mapped to 3. ARAL 04 #80399–80411 has both defender timers
   and the two decrements for slot 5. A receiver must have witnessed
   both the application and this structure’s death. A rejoin must
   preserve the remaining protection count without replaying a bounty.

In the simulation, [reward distribution](../crates/sim/src/ecs/progression/reward.rs)
finishes a single defeat before emitting `AralStructureLost`. The
[contact plan](../crates/game/src/abilities/hero_wire/contacts.rs)
uses this boundary to project the guard changes for each receiver. It
also projects Ringo’s grants and spends by instance. In games 02 and 04,
62 distinct grant instances and 58 explicit cancellations were observed.
All 58 cancellations clear keys 3, 8, 9 and 10 immediately before
`040D`. A split projectile can precede the primary. The four grants
without an explicit cancellation provide no general expiry rule.

## Reconcile the scoreboard

* **Finisher and credit.** Use the killer in `0430` for the victim’s
  turret-death byte at `048D+0x260`. Use `041C/41` for the credited
  hero. In ARAL 01 #35862 turret 2012 finishes hero 1504, hero 1503
  receives 400 gold and hero 1505 receives 200. In Solo, turret 2009
  finishes 1520 twice with no hero bounty. The [combat counter check](../scripts/verify_combat_counters.py)
  tracks the kill, death, assist and creep counters separately.
* **Damage.** Accumulate negative `041E` amounts using binary32
  rounding after each addition. A lethal hit can exceed remaining HP.
  The five personal columns start at `+0x60`. Team totals at `+0x63c`
  separate turrets from crystals and minions from other sources. The
  final tower count at `+0x63a` follows enemy tower deaths. Crystal
  destruction adds no turret kill. Hosted Rise includes armories and
  crystals in personal structure damage. The Solo original cannot
  distinguish this case.
* **Economy.** Follow positive income from the opening balance, kill
  and creep awards, and [passive income](native-progression.md#passive-income).
  Take the five- and ten-minute snapshots after that tick’s income.
  An original stream lacking the exact clock uses the next passive
  payment as an upper bound. Purchases affect spendable gold. Net
  worth retains the earned gold. Personal five-minute worth truncates
  fractions, while team means retain them. Count each `043F/44`
  ambient award once per instance.
* **Cameras.** Join each `044C` point activation to the same owner’s
  `043D` handle for template 526. The seven original games contain
  48 placements and 16 camera deaths. Each camera death pays five
  gold without creep score or XP. A late sighting can supply the
  first evidence of an enemy camera. Count its identity once.
* **Termination.** Require a single adjacent `048D`, `03F1` pair.
  Reason 0 requires a shattered enemy crystal. Reason 2 is a surrender.
  The ARAL crystal path keeps the clock running for six seconds before
  the report. The tower payment check stops at the shatter.

## Check all six hosted views

[The seat audit](../scripts/verify_aral_seats.py) checks recipient IDs,
file digests, tick labels, teams, hero lives and the terminal pair.
Teammates must agree on shared hero hits and camera deployments. Each
seat’s own delivery is then checked against the complete report. The
reported ordinals still belong to the designated `live.vgr` receiver.

An impact hidden from the caster’s team needs the actual negative
`041E` from all three defenders, a hidden victim and independent
evidence for that contact. The following cases come from hosted runs.

| Case | Additional evidence |
| --- | --- |
| Posthumous hit | Death of the caster and loss of sight both precede the hit, with no intervening respawn |
| Living caster | A shared earlier hit of the same type and a matching source reveal in all six streams at the impact tick |
| Brush entry on the hit tick | The same pair of reciprocal `043E/62` instances in both teams and immediately before the defenders’ hit, in addition to the living-caster evidence |
| Inara B on brush entry | A shared point cast and source reveal, another shared victim with the same hit and mark, and the hidden victim’s own `043E/1162` |
| Varya storm | A common target warning and strike child with its matching permanent aura. After 16 ticks the defenders see the corresponding hit marker, reciprocal reveals and crystal hit |
| Ringo burn | A common initial crystal impact and `043E/382` on the carrier. The identical damage pulse must occur on every elapsed second of the four-second mark |

Only the audit combines this evidence. Gameplay retains each team’s
visibility rules. A wholly hidden camera requires the owner team’s
activation, matching placement, aura and initial visibility rows. Older
recordings without the five companion files have only the single-view
check. Missing companion files in an indexed set fail the audit.

## Interaction rates and unresolved statistics

The reader identifies `048D+0x2c0` as average interactions per minute
alive. A positive value agrees with a negative non-self `041E` in 42
of 52 player slots. The other ten slots have zero for both. Solo actors
1517 and 1521 each hit only jungle monsters 75 times, yet their rates
are 19.830566 and 24.442326. Actor 1516 heals itself 17 times and has
a zero rate.

For ARAL, the denominator uses the full respawn timer at each death.
Across the 34 positive rates in seven full recordings, there are 68
initial `0433` timers after `0430` and 26 later countdown updates.
Deduct the initial timer once, including the ten deaths still awaiting
respawn at settlement. In ARAL 01, actor 1500 dies at #44045 with
about nine seconds left. Deducting the 29.340364 seconds announced at
#44063 gives 85 interactions and the same match clock as the other
four active players.

The [outcome verifier](../scripts/verify_match_outcome.py) sums those
initial timers as `D` for each actor. It uses the elapsed arrival time
`E` from `03EF` to `048D` to estimate the nearest integer count
`n = round(rate × (E − D) / 60)`. Each positive rate then gives an
independent match duration `T = 60 × n / rate + D`. The maximum spread
within any game is 0.0411 ms. Every estimate is within 15 ms of `E`.
The Solo recording lacks these initial `0433` rows.

The [interaction audit](../scripts/audit_aral_interactions.py) tests a
candidate rule. Count the first negative non-self impact and each such
hit at least one second after the last counted hit. Stop at `048D`.
In ARAL 00, three further hits from actor 1504 arrived 102 ms after
the report. Including them would add one to the estimate.

| Game and actor | Reported rate | Seconds T − D | Implied count | One-second count |
| --- | ---: | ---: | ---: | ---: |
| ARAL 00, 1502 | 20.966858 | 392.0473 | 137 | 132 |
| ARAL 07, 1502 | 17.895035 | 217.9375 | 65 | 64 |
| ARAL 07, 1501 | 28.796848 | 266.6959 | 128 | 135 |

The seven ARAL recordings imply 2,507 events. The 34 positive rates
cover 8,005 negative non-self hits. Of these, 94 arrived while the
source was dead and 167 after `0452`. Positive `041E` values on another
hero of the same team account for 240 additional records.

| Events eligible for one-second spacing | Estimated total | Exact counts | Sum of absolute errors | Within ±20 ms bounds |
| --- | ---: | ---: | ---: | ---: |
| All negative non-self hits | 2,514 | 16 | 39 | 33 |
| Only while the source is alive | 2,499 | 13 | 46 | 31 |
| Only before crystal shatter | 2,475 | 12 | 56 | 28 |
| Both restrictions | 2,460 | 10 | 63 | 26 |
| All negative non-self hits plus positive ally impacts | 2,524 | 16 | 39 | 33 |

The final column tests sensitivity to arrival time. Each impact can
move independently up to 20 ms in either direction, preserving order.
The earliest feasible counted hits give the upper bound. Delaying each
forced hit to its latest time gives the lower bound. These per-player
bounds do not recover a shared server clock.

* Ylva's rate in ARAL 01 implies 32. Removing her 23 hits while dead
  leaves an upper bound of 28.
* SAW's rate in ARAL 06 implies 18. His 57 hits give 18 at both bounds.
  The 27 before crystal shatter give 13 at both bounds.
* Lyra's rate in ARAL 00 implies 137. Her 400 negative hits give 130–132 and
  still reach only 136 with ±150 ms. Adding her 223 positive ally
  impacts gives 138–141 at ±20 ms and 137–142 at ±30 ms. At ±30 ms
  this variant covers all 34 counts, but still has only 16 exact
  matches at the recorded times.

The counting rule remains unresolved, so the host leaves this field
zero. The audit lists players with a zero rate and excludes them from
the comparison. Pass one or more complete, timed ARAL deliveries.

```powershell
python -B scripts/audit_aral_interactions.py --jitter-ms 20 live.vgr
```

The table uses `audit(rows)` on the original arrival times, with each
row holding seconds, opcode and the complete body. Converting those
times to VGR binary32 seconds relative to `03EF` can change a decision
at the one-second boundary. ARAL 00 actor 1500's impacts #80673 and
#80854 are 0.999992132 seconds apart. Their VGR timestamps differ by
exactly one second, raising the estimate from 111 to 112.

The 19 auxiliary words at `+0x590` have unresolved meanings. Counter-jungle
farm and smurf scores are zero in all occupied original slots. The
first-objective time columns have no nonzero sample to establish their
units. The [wire layout](game-wire.md) describes the known columns and
the limited evidence for mixed equipment and long purchase histories.

## Run focused checks

From the repository root, these tests exercise independent packet
fixtures and reject missing, reordered and corrupted evidence.

```powershell
python -B -m unittest discover -s scripts -p 'test_verify_aral_tower_rewards.py'
python -B -m unittest discover -s scripts -p 'test_verify_aral_seats.py'
python -B -m unittest discover -s scripts -p 'test_verify_match_outcome.py'
python -B -m unittest discover -s scripts -p 'test_audit_aral_interactions.py'
cargo +1.100.0 test --locked -p halcyon-game --lib -- 'aral_towers::' 'aral::guard::' 'double_down' 'ringo' 'result_frames::'
cargo +1.100.0 test --locked -p halcyon-sim --lib -- 'double_down' 'aral_tower'
```

Use the [suite rescan](seeded-gameplay-qa.md#run-the-full-protocol-comparison)
for saved matches. Read the `outcome/` entries in `checks.json` before
interpreting `outcomes.tsv`. A failed audit can omit that row.
