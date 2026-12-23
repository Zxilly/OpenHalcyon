# Seeded gameplay QA and original-client replay evidence

## Run the full protocol comparison

Run this from the repository root with Rust 1.100.0 and Python 3.10 or newer.
Use the ordered original Solo VGR directory and all three existing decoded
ARAL previews. The reference files stay outside the repository. Each new
suite and each output directory must have a fresh name.

```powershell
$references = @(
    '--solo-reference', '../vg/_ana/vgr',
    '--aral-reference',
    '../vg/_ana/HackedGlory/reports/decoded_matches/20260403_150848_ff8a37e1.jsonl',
    '../vg/_ana/HackedGlory/reports/decoded_matches/20260403_192414_8033dd36.jsonl',
    '../vg/_ana/HackedGlory/reports/decoded_matches/20260403_213752_b98d3255.jsonl'
)
# Check all complete original gameplay messages with the Rust codecs.
python -B scripts/run_protocol_parity.py @references --codec-only --output target/codec-report
# Run simulations for changes to the server or AI.
python -B scripts/run_protocol_parity.py @references --generate --suite target/parity-a --output target/report-a
# Reuse the saved matches after changing a decoder or validation rule.
python -B scripts/run_protocol_parity.py @references --suite target/parity-a --output target/rescan-a
python -B scripts/run_protocol_parity.py @references --generate --suite target/parity-b --output target/report-b --baseline target/report-a
```

`--codec-only` reads the same four pinned inputs and requires no local game.
After scene setup it sends complete messages through a local pipe to the
`codec_matrix` example. The example reads the production field projection,
rebuilds the typed body and compares the opcode, length and bytes. It
continues after individual failures. It omits truncated previews and never
fills in missing bytes. A lost typed writer on a pinned complete gameplay
record fails the scan. Only aggregate counts and zero-based record numbers
are written to the report. The full scan also checks the five local streams.

This detects changes to known codecs without waiting for the AI to reproduce
a situation. Matching bytes cannot establish semantics, server decisions,
timing or event order. Use the full comparison for those questions.

`--generate` builds the test binaries once and runs private copies with at
most three recording workers. Omit it to scan a saved suite. The command pins the observed
reference frames by SHA-256. It checks queue, receiving seat, team and hero
template in every slot before comparing events. A failed check is recorded
alongside results for the other matches. Keep the output local.

| Sample | Compared input | Limits |
| --- | --- | --- |
| Solo Rise `c65272bb` | Original VGR against two local VGRs with medium and very easy bots | The same reference appears in both pairs. Count it once when totaling original observations. |
| Casual ARAL `ff8a37e1`, `8033dd36`, `b98d3255` | Three local six-seat rooms, each recorded from the corresponding receiving seat | The live file contains the receiver's match settings and scene traffic. The full draft and transport prelude have different coverage. Only the first 46 body bytes are comparable. |
| Blitz Solo | Ten seeded matches, each executed twice and checked against the typed replay reader | Measures local skill execution and wire invariants for 57 playable templates. The four reference inputs supply no Blitz pair. |

The ARAL recorder also writes ordinary replay chunks. The comparison uses
`live.vgr` to keep synthetic checkpoint restores out of the live message
sequence. ARAL fixtures use the 18 declared skins and submit the 17 observed
talent choices (including two explicit skips) before the first bot decision.
The remaining seat has no recorded choice. Timing of those requests, items,
visibility, game duration and the sequence of player inputs can differ.
Both ARAL sources run the same scene checks. Before scene setup, the ARAL
preview reader keeps opcodes, widths and only the receiving actor from
`03E9`. The constant-byte scan skips known identity fields.

The offline ARAL recorder saves the five other receivers under
`outcome-seats/`. Its index binds all six VGR files to their receiving
actors and SHA-256 digests. Only the outcome check uses these files.
It checks that the rosters, hero deaths, respawns and terminal messages
agree across seats. Each team must agree on its received hero impacts and
camera deployments. The audit reconstructs each seat’s own outcome.
A missing impact requires a hidden target and the victim team's actual
`041E`. The [reward and result checks](game-rules.md#check-all-six-hosted-views)
describe the evidence for a hit at brush entry and for later pulses.
An unseen camera needs an activation, matching placement, aura and hidden
sight rows on the owner's team. A later sighting counts once. Older suites
without this directory still check only the recorded receiver.

Start with `summary.md` and use the following reports together.

| Report | How to read it |
| --- | --- |
| `checks.json` | Independent validation outcomes, including wire rules, checkpoint recovery and progression. |
| `aral-stun.txt`, `stun-items.tsv` | The first live stun of each lock needs a correction and a full interruption. A marker alone requires a different, unexpired instance on the same actor. Item handles survive partial consumption. The table counts local cancellations without both activation and cancellation evidence in the paired previews. |
| `lane-stuns.tsv` | ARAL lane minion stun groups by source and target template. Each group requires a position and the original four or five cancellation slots in order. No rows means no observed trigger. |
| `cast-energy.tsv` | Per-actor skill coverage. `paired` counts plays with a matching debit on a known cast form. A live debit and release must share the frame timestamp. Untimed previews use record adjacency. The count splits into `reference_cost` and `unseen_cost` by amount. `no_reference_cast` counts payments with no original cast for comparison. Neither an unseen fee nor a matching amount establishes the correct rank or talent. |
| `cast-fees.tsv` | Each eligible play, preceding debit, ordered grants and selected talent. `same_rank_in_replay` requires the template, opcode, selector, rank, talent, talent level and price in a pinned recording. `windows_status` independently compares the [PC price table](windows-client.md#check-a-skills-energy-cost). An empty debit ordinal with `free` records an observed zero-cost release. |
| `outcomes.tsv` | One row per stream. Check crystal death and shatter against the winner and reason, then sum negative `041E` impacts by structure and source. Blank report fields indicate a truncated preview. The nineteen auxiliary words are preserved as observations. |
| `contrasts.tsv` | Comparable contexts with observations on both sides and no common encoding. Rows are ordered by the smaller sample count. A skin or a different ability variant can explain a contrast. |
| `review.tsv` | Differences grouped by queue. The evidence column distinguishes a missing observation in one pair from absence across the whole queue sample. |
| `differences.tsv`, `features.tsv` | Per-pair details and complete support counts. Body offsets start after the two-byte opcode. Constant-byte candidates require at least three observations on each side. A constant within one recording may be a dynamic value. |
| `coverage.tsv`, `opcodes.tsv`, `rpc.tsv` | Observed widths and decoded fields, the entire Rust opcode inventory and the separate platform evidence table. A server stream cannot certify client requests or platform RPC implementations. |
| `heroes.md`, `ai.json` | Per-template registrations, local actions, overrides, effects, missing selectors and execution counts. Hero sequence entries describe nearby messages within 16 records. They do not establish causality. |
| `new.tsv`, `not-seen.tsv` | Added and disappeared difference keys against the supplied baseline. Inspect the trigger before treating a disappeared observation as a fix. |
| `baseline-contrasts.tsv` | Each previously disjoint context, including unchanged rows. A shared value can result from different gameplay, including a change of winner. |
| `baseline-casts.tsv` | When both reports include selectors, filter nonempty `missing_before` to track the original gaps. Check `missing_now` for regressions in individual receiving streams. A changed reference requires a rescan. |
| `evidence-changes.tsv` | Changes in shared widths, field values and hero actions for the same reference context. `disjoint` means both sides triggered without a common form. `not observed` means the local trigger is absent. `gained` and `lost` track individual reference forms even when others still match. A changed reference calls for rescanning the old suite with the same decoder. |
| `codecs.tsv` | Per-stream opcode and width counts for typed rebuilds, decode-only, opaque, failed and short messages. Width includes the opcode. Rebuilt bytes exclude the opcode and suffixes retained outside the typed prefix. A field may itself contain opaque bytes. The first failing record is indexed before prelude and short-record filtering. |
| `selectors.tsv` | Each playable non-auxiliary selector with its trigger condition. Point and target casts stay separate. `paired` and `unseen_in_pair` refer only to comparisons with that original roster. `other_local` and `blitz` can identify an existing implementation to inspect without implying it works in that pair. |

Exit status 1 indicates an incomplete or failing validation. Status 2
indicates a successful run with new difference keys against the baseline.
Status 0 means the checks passed and the baseline comparison, if requested,
found no new keys. The first scan can have many differences even at status 0.
Differences in occurrence counts alone remain visible in `features.tsv`.

### Casual ARAL evidence

For a historical run missing non-viewer grants, record a second suite with
only grant delivery changed. Run
`python scripts/compare_cast_grants.py BEFORE AFTER baseline-fees.tsv`.
The comparison requires matching room IDs and the same ordered non-grant
records, including timestamps and payloads. A changed decision, position,
debit or viewer invalidates this comparison. Keep the old ordinal, rank and
fee classification alongside the new evidence. Do not transfer grants from
an AI run with different decisions.

Rank is the number of prior `043A` records for this actor and selector.
An unspent point can leave the total below the hero level. A stream missing
some grants can understate the rank. The PC check rejects an impossible
rank or a contradictory known cost. A missing rank stays unknown in the
ledger and fails the complete-suite check. An old recording may lack the
grants supplied by its grant-only re-recording.
The `free_casts` count requires the fifth grant of Inara A or Celeste B.
A preceding energy recovery is distinct from payment.

The original `ff8a37e1` records 11582–11585 show a dead hero receiving
gold, XP, a level and the next XP threshold. The three local receiving seats
check this progression independently of sight. Newly declared heroes already
have the updated balance in their declaration.

In the seven original ARAL captures, each of the six starting positions
appears seven times. Capture 07 records 12312–12313 show a position
correction immediately before normal sight returns for the same actor.
The originals also contain movement while hidden. In a recording from one
seat, the host can register an unseen opponent at a starting position.
`verify_wire_contract.py` counts the first `042E` separately only when
the ARAL viewer, opposing team and hidden `03F3` position are known and
the next record at that timestamp is the viewer's `042B` sight gain.
Intervening movement, life changes or visibility rows invalidate this
classification. See `corr_042e_aral_reveals` and `sample_aral_reveal_jumps`.
The next walk starts at the revealed position.

The opening 8.1 units/s check is a limit for hosted replay QA. Original
TCP segment arrival timestamps include delivery jitter. Applying the same
short-interval calculation to the seven original ARAL streams with 03EF at
time zero yields maxima of 8.512–10.422 units/s. Those maxima do not
establish an authoritative speed limit. Compare the first hero route with
the [opening delay and platform refreshes](live-captures.md#aral-opening-movement)
before attributing an early departure to a speed modifier.

The three original streams contain 295 paid casts across 27 forms. The debit
comes immediately before play, or before the same caster's stop. Amael A can
also have a position correction after that stop. Keep the movement records
in the input. Lyra's second missile and Varya's basic attack chain use
separate debits. The recorder saves the pre-shot energy for visible Lyra
missiles in `lyra-energy.json` beside the matching `live.vgr`. The audit
checks the file digest, record number, actor and projectile before accepting
an exact remaining-balance debit. Older recordings without this evidence
still require the full fee.

The three original openings grant both starter items explicitly, then
apply a permanent self buff per hero before match start. The previews
end before the inventory fields in `03F3`. Empty initial slots are an
inference to avoid double grants. Reconnects retain their inventory.
The live stun check can reuse an item template only after the pinned
originals show both its activation and a cancellation while held. Grant
instances, consumption, and the order of references come from each local
recording. Inspect `stun-items.tsv` even when the check passes.

### Blitz projectile overlap and turret barriers

The [local Blitz samples](../scripts/fixtures/blitz_contact_overlap.tsv)
come from hosted matches. They exercise the verifier separately from the
original client references. Malene's Tendrils and Magnus's Binding can
cross a ranged basic attack in the same update. The verifier associates
each such contact with a prior ability release, a directed projectile,
matching launch and destination data, and the corresponding crystal
impact. Unmatched contacts still count toward the zero-delay check.

Two contacts with equal damage identify a Tendrils or Binding volley. A
target near the end of the Tendrils fan can meet only one ray. The
verifier accepts that single contact when the walked position puts the
target on exactly one ray, first reached on the tick of the hit.

A turret's first shot can spend only barrier. For a same-target sequence
on Grace, the verifier requires a live barrier, known armor and distinct
projectiles in order. It then checks the remaining barrier and Grace's
passive and active reductions against each subsequent impact. The
recorded sequence in the local sample reaches a 2.25 multiplier with a
2.07 observed damage ratio after the passive reduction.

In a [second hosted sequence](../scripts/fixtures/blitz_guard_switch.tsv),
the turret opens on Grace, hits Baron twice, then switches back to Grace
during her guard. The second hit on Baron reduces his barrier from 690
to 349.105 without touching his HP. All five launches must match their
windups, armor samples and observed damage or barrier loss. Only then
does the verifier remove the active guard's effect on the peak. The
report retains the observed 1.272 ratio alongside the verified 2.25
ratio. Both sequences use the same 1.4 threshold.

## Generate and verify

Use a new absolute output directory under an existing parent. The ignored test runs ten six-seat
Blitz Solo matches with the standard AI. The default seed is 20261124. Every playable hero appears
in the roster. Each match runs twice to compare authoritative outcomes and replay record payloads.

```powershell
$env:HALCYON_QA_HERO_CAMPAIGN_DIR = 'D:/Temp/gameplay-campaign-20261124'
$env:HALCYON_QA_HERO_CAMPAIGN_SEED = '20261124'
cargo +1.100.0 test --locked -p halcyon-game --lib seeded_hero_gameplay_campaign -- --ignored --nocapture
python scripts/verify_hero_campaign.py $env:HALCYON_QA_HERO_CAMPAIGN_DIR > D:/Temp/gameplay-campaign-inventory.json
```

The output contains `campaign.json` and one UUID directory per match. Preserve each directory's
manifest, seat-zero stream manifest, header, and numbered VGR chunks together.
The room also contains `health-witness.jsonl`, an offline authority sample every 250 ms.
Each sample contains the tick, actor wire ID, one-based team, seat-zero visibility, current
and maximum health, and planar position. The witness stays on the host. Compare by room,
actor ID and replay time before interpreting UI readings. Host packet checks do not certify the
native overhead bar or spectator HUD; capture and verify those separately on the device.

The campaign reconstructs current HP from hero declarations, flat item-health changes,
resource sets and additions, health impacts and deaths. The CE Solo recording `c65272bb`
shows Inara at 805 HP at 10.042 s and 955 HP at 20.044 s. A single `0x041C` flat health
addition of 150 at 15.028 s accounts for the difference. A decoder that only follows
`0x041D` absolute values misses this purchase.

For standard Blitz the host accumulates small, unreported heals until the difference reaches
0.5 HP or the next one-second regeneration update. This batching policy follows the host's
Blitz regeneration clock. The campaign requires exact HP at each whole second and an
absolute difference below 0.5 HP at the intervening samples for visible, living heroes
before settlement. The Solo recording does not establish a Blitz-specific batching period.

The final `.vgr.partial` can contain a complete natural ending because the game ended before the next
rotation boundary. Verify archives with `complete: true` in `campaign.json`. The verifier
recomputes ordered VGR payload SHA-256, checks the manifest and
header, and reads the final Blitz score sets, hero inventory and result using the Rust protocol
types. Its JSON includes an inventory of all ten rooms and the natural A/B/C coverage by layer.
A typed simulation effect is a separate criterion from a cast attempt, acceptance or execution.
The report keeps the missing hero/slot pairs for each criterion.

### Special events by hero

Generate the client and simulator inventory alongside the campaign. Choose a new output file.

```powershell
$env:HALCYON_QA_HERO_INVENTORY = 'D:/Temp/hero-inventory.json'
cargo +1.100.0 test --locked -p halcyon-sim --lib hero_special_event_inventory
Remove-Item Env:HALCYON_QA_HERO_INVENTORY
python -B scripts/hero_event_report.py $env:HALCYON_QA_HERO_CAMPAIGN_DIR D:/Temp/hero-inventory.json --output D:/Temp/hero-events.md
```

The report verifies each archive and checks that the template and hero key
agree before combining repeated seats. It lists direct target and point
records per selector, named callbacks, ability overrides and buff definitions.
The kit inventory also lists each template's resource, perk and registered
hooks. It separates 57 playable templates from four inventory-only entries
and distinguishes missing reference data from a hero seen without a skill cast.
A cast under a replacement may have zero records at its original index.
For example, a weapon-path Idris can execute A under selector 2 with a
recorded replacement from 0 to 2. The report keeps those observations separate.

The **Selectors without a direct record** table lists each zero by inventory
ability ID. Active entries are player actions. Conditional entries depend on
the current form, path or ability state. For example, Viola's Tempo requires
two Harmony notes and one Discord note in any order. Cancel entries end an
active skill. Automatic entries describe effects such as Ozo's landing, while
Talent and Internal entries identify talent variants, queues and placeholders.
An override is listed only when recorded for that index. These labels explain
what to investigate. They neither establish the cause of a missing record nor
add to direct coverage.

The following local tests cover cases that need specific circumstances.

- Viola's Harmony scales with bonus health and stacks twice. The caster
  aims through an ally who can gain barrier. Three Harmony notes prepare
  Fleeting Song, which the client description allows during a stun or
  silence. The player and both bot controllers exercise this exception.
  The available reference recordings do not show the cleanse.
- Baptiste's Fearsome Shade can apply fear and knockback together. The
  fear timer starts at impact, but the victim waits for the forced move
  to land before walking. The regression checks all five flight ticks
  and the first step away from the caster.

Add `--reference D:/Temp/one-match` to include an independent VGR recording.
Use the chunks from a single match. The comparison joins by hero template and
distinguishes target casts (`0x0415`) from point casts (`0x0416`) even when their
selector numbers match. It counts each combination once across repeated picks.
It also lists buff IDs attributed to a source hero only in the reference.
Queue rules, items, team vision and the chosen build can all affect these
differences. Review the original records for timing, instance IDs and stack
changes before treating any difference as a missing effect.

Use `--aral first.jsonl second.jsonl` to include existing decoded iOS
ARAL previews. This option also works alongside `--reference`. The reader
skips the metadata line, checks the server record sequence, ARAL scene and
six distinct declarations, then follows actor IDs within each match. Only
the scene and hero declarations may use truncated prefixes. Casts and buffs
require complete messages. Do not concatenate matches or treat the previews
as timed VGR streams.

The combined table counts unique template, cast type and selector triples.
It distinguishes declared templates from those with observed skills.
Auxiliary and unknown indices have a separate table. A recorded action in
one queue does not demonstrate the same behavior in another queue.

Join each inventory `profile.template` to `matches[].outcome.heroes[].template` in
`campaign.json`. The inventory includes four non-playable templates. The client definition
list can contain internal effects, talents and disabled actions. Only the selector table
provides indices for that array. A runtime variant can share a primary action or use
a separately observed selector. Perk hooks describe the registered callbacks and static
modifiers. Some heroes also have mechanics in the combat engine.

Every seat has a `wire_actor` and a `special` section with three independent observations.

* `named` retains the tick and the full hero event, including passive activation, consumption,
  reboot and recovery. Alpha owns her reboot event even when another actor caused the damage.
* `simulation` counts distinct effects by source and records their first tick. It includes
  active child instances, buffs, forced movement, channel pulses, overrides and projectiles.
  Cast projectile references already present in the event stream count once.
* `replay` counts decoded records visible to seat zero, including ability selectors, charge
  updates, replacements, projectiles, child lifetimes, zone lifetimes and buff mutations.
  Fire records refer to the shooter's current connection slot. A buff mutation inherits the
  source of its original application through the target and instance pair.

The first tick in a recording uses the replay clock. A declaration during visibility recovery
can repeat an existing effect. Common item and team effects can also appear in these counts.
Check the definition, recipient and trigger before treating any of them as a hero mechanic.
An absent action in a bot match leaves that branch unverified. Keep native Solo and live
multiplayer samples separate when comparing these observations to client captures.

The live virtual player submits purchases and ability ranks before choosing its combat order.
For example, Adagio B costs 155 energy at rank three and 180 at rank four. With 174 energy
on the upgrade tick the controller must choose another action. Diagnostics count main orders
at submission, once per decision. This includes the automated owner. Purchases, ranks and
concurrent active items do not count as extra combat decisions.

The range audit takes positions and ability ranges from the same pre-tick state. Releasing
Inara's second B consumes the 15-unit follow-up and restores the 5-unit kick. Reading the
range after the tick would flag a legal follow-up as out of range.

To compare a separate run of the same seed, set a second fresh directory and run the generator
again, then pass `--compare D:/Temp/gameplay-campaign-repeat` to the verification script. Both
archives are verified independently and their campaign results and VGR payload digests must
agree. Wall-clock start metadata, stream-directory UUIDs and the header record are excluded from
the equality check. Header identity and format are validated per archive.

To inspect one complete server archive independently, pass its UUID directory to the Rust example.

```powershell
cargo +1.100.0 run --quiet --locked -p halcyon-protocol --example campaign_replay_check -- D:/Temp/gameplay-campaign-20261124/MATCH_UUID
```

## Compare tracked basic attacks

The shot checker pairs targeted plays with their tracked launches. It
distinguishes the projectile owner's scene slot from the actor ID and
checks the target when it is another declared hero. A cancelled windup
can have no launch. A duplicate launch without a second play is an error.

```powershell
python -B scripts/verify_hero_shots.py --vgr D:/Temp/c65272bb --aral D:/Temp/ff8a37e1.jsonl --aral D:/Temp/8033dd36.jsonl --aral D:/Temp/b98d3255.jsonl
$archives = Get-ChildItem D:/Temp/gameplay-campaign-20261124 -Directory | ForEach-Object { '--vgr'; $_.FullName }
python -B scripts/verify_hero_shots.py $archives
```

The reference set contains 470 matching launches across 15 selectors.
It covers Skye, Caine, Lyra's primary, and the following special cases.

| Hero | Target play | Tracked projectile | Evidence |
| --- | --- | --- | --- |
| Ylva | 11, 12 | 188, 189 | Separate default and alternate muzzles |
| Ylva | 10, 9 | 191, 192 | Early and full charge replace an ordinary shot |
| Idris | 11 or 12, 10 | 122, 123 | Both crystal hands and the empowered attack use CenterBody |
| Celeste | 7 or 8 | 16 | Mouth on Queen T3, the only observed skin |

The checker also follows 72 Lyra heavy missiles in `ff8a37e1`. Each uses
operand 64 on the primary's target, between an energy debit and the shared
attack cooldown. All nine debit amounts from level 4 through 12 are checked
bit for bit. A local VGR can omit the debit when energy reaches zero.

Ringo's ARAL check covers 95 primary shots in `b98d3255`. Ordinary attacks
use 89 or 91 and critical or Double Down attacks use 90 or 92, depending on
Twirling Silver. All 33 CenterBody split shots use 89, immediately followed
by a 91 or 92 primary with the next projectile ID and a different target.
The checker skips this mapping for other modes.

The local run can exercise a subset. The checker reports its actual counts.
ARAL previews truncate declarations before the scene slot. These three
recordings use hero IDs 1500–1505 and slots 16–21. VGRs carry the slot
explicitly.

## Compare a Solo Rise match with the reference lineup

Use the original ordered VGR chunks for `c65272bb` and a fresh output directory.
The regression runs the ten-seat draft with seed 20261124. The default is
`medium`. Set `HALCYON_QA_SOLO_DIFFICULTY` to a lobby value such as
`very_easy` to test another setting in a separate output directory. The run
stops on victory or at one simulated hour. The player's seat becomes a bot
after scene confirmation. The reference player's decisions and input timing
are not reproduced.

```powershell
$env:HALCYON_QA_AI_REPLAY_DIR = 'D:/Temp/solo-rise-reference'
cargo +1.100.0 test --locked -p halcyon-game --lib offline_ai_5v5_reference_roster -- --ignored --nocapture
$match = (Get-ChildItem -LiteralPath $env:HALCYON_QA_AI_REPLAY_DIR -Directory).FullName
python -B scripts/compare_solo_replay.py D:/Temp/c65272bb $match --strict-checkpoints --output D:/Temp/solo-rise-events.md
python -B scripts/verify_wire_contract.py --strict --include-partial $match
```

Run both readers after the recorder closes. A short last chunk retains its
`.vgr.partial` extension even when it contains the statistics and end messages.
For reconnects, run `verify_wire_contract.py --include-partial` on each
`seat-*` directory separately. A connection can start in a partial chunk too.
Directory scans skip partial chunks by default. An explicit partial file
remains readable. The reader follows the manifest when present, skips
`header.vgr`, orders numbered chunks numerically and prefers a complete
copy of the same index. Keep separate native matches in separate directories.

The strict checkpoint check rebuilds each viewer's published visibility rows
and death phase from live events. All 130 hero declarations at the 13 original
seek points match, including five for dead heroes. It also checks for omitted
or duplicate declarations and extra visibility messages at seek time.
The comparison checks each chunk's compact roster, stable viewer, empty pick
fields, Solo mode and advancing scene clock. It checks the scene boundary and
transport alignment on live messages. It separates casts, projectile
types, cooldown keys, update modes and source effects by team and scene slot.
For each health impact it compares the sign, presentation word, damage class
and flags. This distinguishes Baron's splash from a primary rocket and both
parts of Inara's Dance of Leaves. The two Tony players occupy slots 17
and 21. The damage order table groups negative operands by timestamp,
attacker and target before comparing the ordered components. Simultaneous
independent hits can also appear together. Check the raw records for
magnitudes and timing. Checkpoint effects count only towards
checkpoint coverage. They cannot supply evidence for a live ability.

A missing event can reflect a different fight, inventory, visibility or match
length. An observed opcode and size do not establish the field values,
ordering or visual outcome. Inspect the underlying events before interpreting
coverage. The separate strict checks cover timing and cross-message invariants.

### Interpreting combat and movement differences

- For Alpha, Idris, Inara, Skye and Tony, 22 ordinary attack timers in
  `c65272bb` agree with a period of one second divided by attack speed to
  within a 20 Hz tick. The two early Jawbreaker timers fit an additional
  0.2 in that calculation. Their declarations show no attack speed bonus.
  The host keeps the committed deadline. Samples taken during the first
  fraction of a new swing can still show the previous timer in the reference.
- At 75.251 seconds in the Solo recording, Tony's third Jawbreaker punch
  and a Stormguard Banner proc hit neutral 9205 in that order. The
  controlled test makes the passive ready after the second punch and
  checks for the single extra 250 true damage on the third. It does
  not count as a direct match in an independently played recording.
- The median delay across 20 paired Baron plays and launches is about
  0.41 seconds. Rise uses eight ticks. If the primary minion dies after
  launch, the rocket can still damage nearby units at its last location.
  The combat regression checks both orders of mortar and splash damage.
  The replay comparison still requires the exact same timestamp.
- A recorder can group several updates under a single timestamp. In
  `c65272bb`, the Varya damage sequence at 107.874 s contains five
  intermediate 0.3-gold updates to the same player. The Baron sequence at
  124.874 s contains one. The comparison reports those counts separately.
  They provide evidence of ordering within a batch and do not add matches.
- Across 33 complete Varya beam groups, 29 have three fractional income
  updates from 961 to the second 962 and five to 963. Rise models the
  refresh after six ticks and the charge after ten. The initial hit delay
  of one tick is an estimate. The shared timer starts at the charge.
  If the initial hit killed its target, the beam can continue to nearby
  targets without dealing primary damage a second time.
- A tower can fire before a shield appears and hit after it appears. The
  ramp check requires projectile and shield evidence before counting a
  fully absorbed hit. It also checks subsequent damage ratios.
  For Tony the first two shots can both leave a positive balance on the
  same barrier. The check reconstructs both losses and requires the third
  shot to damage HP at the expected multiplier. Expiry cannot count as a hit.
  A single shield update can include a tower shot and a Forward Barrage
  hit. To separate them the checker requires five distinct aligned shots
  from one cast at the same point. Four equal surrounding shield losses
  establish the barrage amount. The excess on the middle hit must predict
  both following HP losses at 1.625 and 2.25 times the tower opener.
- Skye's Forward Barrage can produce a crystal impact on the tick that
  a basic projectile launches. For short flights the checker requires
  two consecutive barrage shots with matching detonation IDs, a cast
  window and two impacts on the same target. The usual 150 ms flight
  minimum still applies to other projectiles.
- Suri Strike can shorten Forward Barrage's cooldown. Compare the updated
  `0428` for key `43A890D8` to the next `048A` and subsequent `0416/0`.
  A second `0428` on the B release tick can update A without a new A cast.
  The host uses the simulation deadline. The available Solo recording
  contains no Skye A or B release to confirm the original update mode.
- A Warhawk missile can damage the player just before `0410` appears in
  the same frame. The check pairs the `040E` projectile ID, profile,
  definition 201 and landing coordinates with that impact. It counts
  recurring burns only after a matching player hit and two or more
  equal smaller hits spaced half a second apart within the eight-second
  zone. This verifies backing events in the recording. Rendering still
  needs a client check.
- A Vanguard application contributes movement distance only for its active
  time. A checkpoint carries the speed layers last sent to that seat so the
  next incremental update has the same starting point after a seek.
  Ghostwing's knockback uses the host's short push timing. The reference
  ends before that encounter, so the animation speed remains unverified.
- In the original Solo VGR, the checkpoint at 50.042 s resumes Varya's
  previous route. Two adjacent gold and XP pairs arrive with the snapshot.
  Twelve pairs through the stop at 51.077 s imply eleven 100 ms intervals
  plus at least one movement step. The check retains the segment and its
  10 percent speed limit. Hosted VGRs use their simulation timestamps.

## Export a completed host match for the replay QA mod

Use a trusted OpenHalcyon room archive from this test or a supervised local match. The exporter
accepts one complete, initial seat-zero stream for Blitz Solo and checks the source's two
manifests, typed header, frame order, roster, final inventory, score snapshots, and natural result.
The source is read-only. Use a new output filename.

```powershell
$room = 'D:/Temp/gameplay-campaign-20261124/f4faff7c-6ff9-fff7-831b-d68f294cff41'
python scripts/export_native_replay.py export $room D:/Temp/generated-blitz-linear.ohreplay.zip
python scripts/export_native_replay.py verify $room D:/Temp/generated-blitz-linear.ohreplay.zip
```

The exported ZIP contains `replay.json` and ordered chunks named `0.vgr`, `1.vgr`, and so on.
The JSON contains schema `version: 1`, canonical `match_uuid` and `stream_uuid`, `mode`, `seat`,
`terminal_tick`, `team_points` in blue/red order, `winning_wire_team` (1 or 2), six `heroes`
in manifest slot order (`hero`, `team` with blue/red as 0/1), and `chunks` with `index`, `name`,
uncompressed `size` in bytes and SHA-256 for each member. Verification reruns the deterministic
export from the typed host source and compares each ZIP member. Hashes are integrity checks.
Obtain bundles from a trusted local exporter.

The Android LAN client uses a session-named `replayManifest-<session_uuid>.txt` with a paired
session and match UUID. In the tested session, the native Replay button read the live match's
existing `<session_uuid>-<match_uuid>.<index>.vgr` files even after the selector text changed.
The mod's compatibility path preserves that selector and stages verified chunks at the filenames
the client reads, with a private journal and byte-for-byte backups for restoration. The host
`stream_uuid` remains in the ZIP as provenance. The host's standalone `header.vgr` (`VGRH`) and
JSON manifests are omitted. The final host `.vgr.partial` is exported as a numbered chunk when its
typed terminal pair is present.

The modified Android 147219 LAN build played the generated seat-zero Blitz sample `f4faff7c`
through its 15–14 settlement at 3:11, with all six heroes and their Blitz points matching the host.
Five heroes displayed extra equipment icons in the initial export. The continuous export preserves
chunk boundaries, omits repeated grants for an already held item instance, and reconciles inventory
to the validated checkpoint before settlement. It also tracks zone IDs across all chunks and omits
only duplicate active declarations and destroys with no preceding active declaration in this stream.
An ID may be declared again after its destroy, and a zone may still be active at settlement. The
export preserves valid zone frames and other gameplay frame bytes and timestamps.
The same sample played to completion with this export, and all six terminal equipment counts
matched the host report.
Use the continuous export for sequential playback. The original host archive retains its seek
checkpoints. Keep the original client files backed up until the mod reports restoration.

## Verify an unattended generated replay capture

Run the host verifier after a normal device adapter has captured the match and restored the
original recording. It uses Python 3.11 or later and Pillow. Use the campaign runner's version 1
job JSON and a fresh `acceptance` path for the result.

```powershell
python scripts/check_generated_native_playback.py --job D:/Temp/replay-run/MATCH_UUID/job.json
```

The job supplies the trusted typed `host_expected` result, ZIP digest and device directory. The
adapter receipt supplies the carrier UUID, original settlement screenshot, time-stamped replay
PNG files and process history, plus the original Android UI hierarchy XML and screenshots for
native chunk accesses and restoration. Use relative artifact paths within the device directory.
The verifier reads the scoreboard and an increasing native replay clock from the screenshot
pixels. Its calibrated layout covers the tested 2340×1080 Android 147219 LAN UI. The visual
profile is calibrated from the prior observed carrier, genuine generated replay and ordinary
client replay images. It contains numeric glyph masks and a replay control profile.

The final score and clock must distinguish the generated replay from the carrier. Each team's
three `(Blitz points, visible equipment count)` pairs must match the trusted result as an
unordered multiset. The result reports hero-name recognition as `unverified`. Missing pixels,
ambiguous digits, incompatible layouts, matching carrier score and clock, sampling gaps and
incomplete mount or restore evidence yield `inconclusive`. A readable mismatch, confirmed PID
change or recorded exit yields `failed`. `accepted` requires exit code 0 and the matching room
UUID in the acceptance JSON. Exit codes 1 and 2 stop the campaign for failed and inconclusive
jobs, respectively. Use the existing device bundle and process evidence for diagnosis.

To exercise the real screenshot reader against the prior genuine, wrong-room and inflated-item
fixtures, set `HALCYON_QA_VISUAL_FIXTURE_DIR` to the archived device capture directory and run
`python -m unittest discover -s scripts -p test_generated_native_playback.py`. The archived
fixtures validate pixels, and the isolated receipt tests exercise decision and stop rules.

## Verify a normal replay recorded by the original client

The server exposes host-side replay archives at `GET /replays/{match_id}`, its chunk endpoint,
and its HTTP/WebSocket stream. The original client's supported workflow available in this project
is **Replay** on the same match's settlement page. No normal import or URL entry for the generated
archive has been verified. The authorized live spectator history is connected to a running room.
An offline campaign contributes host coverage. A separate originally played, self-recorded room
can contribute a native playback observation.

Keep the operator's room UUID, trusted same-room host witness, and observations together. Start the
capture after selecting Replay, then annotate early and later replay HUD clocks and the first
terminal screen. The verifier consumes the ordinary capture directory directly. Its `frames.jsonl`
rows have `index`, ISO 8601 `time` with offset, and `scene`; recognised scenes are `hud`,
`loading`, `reconnect`, and `settled`. Keep the numbered JPEGs referenced by the clocks and
`settlement.png`. Sample `context.jsonl` around the same window with `time`, `game_pid`, and
`game_activity_visible`. Only a positively witnessed loading or reconnect scene can establish
a reload. Lack of a gameplay TCP connection is normal during local playback.

To prepare a receipt manually, create a fresh folder per replay and keep a copy of the live
settlement screen outside that folder. Select **Replay** and save the replay HUD as `0000.jpg`.
Continue capturing real screenshots about every 5–10 seconds with increasing file numbers.
Save the first replay settlement as `settlement.png` and add a `settled` row with its capture
time. Use `Get-Date -Format o` on Windows for offset timestamps and record the acquisition time
of each image. Keep the match's in-game clock in `clock_samples`, using seconds from the HUD.
For example, `frames.jsonl` can start with this UTF-8 line:

```json
{"index":0,"time":"2026-11-24T18:53:23.070+08:00","scene":"hud"}
```

Use a trusted read-only device diagnostics view to record the visible game activity and PID at
the first frame, every 5–10 seconds, and at the terminal frame. Each `context.jsonl` line takes
the form below. Where activity or PID cannot be observed, leave the sample absent. The checker
can still report an observed terminal screen with continuity left unknown. If a collector already
owns the device, use its output and keep a single capture session for that replay.

```json
{"time":"2026-11-24T18:53:23.070+08:00","game_pid":12345,"game_activity_visible":true}
```

Supply a JSON receipt alongside the capture. For example:

```json
{
  "room": "09e259a2-4977-465e-b6a8-3cba262da9c6",
  "origin": "native_self_recorded",
  "frames_dir": "frames-final-playback",
  "operator_confirmed_replay": true,
  "clock_samples": [{"index": 0, "seconds": 1}, {"index": 55, "seconds": 147}],
  "scoreboard": {
    "team_points": [4, 15],
    "seconds": 155,
    "actors": {
      "Amael": [0, 0], "Viola": [0, 5], "Inara": [4, 5],
      "Blackfeather": [5, 4], "Grumpjaw": [0, 3], "Lance": [10, 4]
    }
  }
}
```

Scoreboard values are operator transcriptions from the same-room replay screenshot, with
`[individual Blitz points, equipment item count]` per hero. The operator attests the origin
and same-room selection. The checker does not perform OCR or interpret bytes as physical-client
observations. The host witness is the matching Rust example result (a single object from the
printed array), or an equivalent same-room witness with `room`, `terminal_seconds`,
`team_points`, and `actors` containing `hero`, `points` and `equipment`.

```powershell
python scripts/check_native_playback.py --room 09e259a2-4977-465e-b6a8-3cba262da9c6 --host host.json receipt.json
```

A completed uninterrupted observation requires witnessed replay clock progress, a terminal
screenshot, the same visible process, no frame gap over 15 seconds and no context gap over 20
seconds before the first ending. The receipt reports a terminal screenshot independently from
this continuity verdict. A receipt labeled `generated_host` has no physical coverage.
Optional `process_exits` rows have timestamp `time`, `pid`, exact `package`, and normalized
`reason`. Use only independently confirmed process exits. The verifier accepts
`native_crash`, `application_crash`, `exit_signal`, `anr`, `normal_exit`, `user_requested`,
`low_memory`, or `other_confirmed_exit`. A matching PID, package and timestamp must fall in
the observed replay window before the first terminal or reload. Only the two explicit crash
reasons classify a crash. An unrelated exit, context gap or missed end leaves the outcome
uncertain. An observed reload before settlement cannot count as an uninterrupted pass.

To record an exit during initial loading or after the last screenshot, include both optional
ISO 8601 timestamps `playback_selected_at` and `observation_ended_at`. Sample the visible game
PID at or just before selecting **Replay**. Keep the observation open until you record the
terminal scene or independently check the device's process exit history. Use an empty UTF-8
`frames.jsonl` if no image was captured. The receipt identifies a matched exit as `loading`
or `playback` based on the first replay HUD. A missing frame alone yields an unknown outcome.

## Run a normal replay campaign unattended

With Python 3.11+, provide an immutable completed seeded Blitz campaign, a local
device runner and an independent acceptance script. The same command works from
a regular terminal or an OS-managed task. No model runs on the normal path.
The host reads existing rooms in manifest order, skips the already validated
`f4faff7c` sample, exports and verifies the continuous ZIP, and compares typed
terminal data with the selected campaign and bundle before launching the runner.

```powershell
python scripts/run_native_replay_campaign.py --corpus $seededCampaign --seed 20261125 `
  --output $persistentRunDirectory --runner $deviceRunner --acceptor $independentAcceptor --limit 2
```

Repeat `--corpus` or `--seed` to include more completed campaigns. Use
`--exclude-room` for a previously witnessed room from another output root. Without
`--limit`, the command runs the available queue. `--follow` polls the given
corpus paths for additions, and requires an operator-managed process. For continuous local operation, use `--produce-from 20261126` in place of
`--follow`. After the verified corpus is exhausted, the standard offline
generator and independent verifier produce one fresh ordinary seed at a time.
Validated seeds publish atomically. Consumed generated seeds retain a compact
provenance index and any failed room's full source. Interrupted production
preserves staging and logs and stops for review. The host never generates
variations from a failure or attempts a failed room again. See `stop.json`
for the last reason the host stopped.

Both subprocesses receive `--job <absolute job.json>`. That version 1 record
binds `room`, `seed`, `world_seed`, `bundle`, `bundle_sha256`, `host_expected`,
`device_directory`, `device_result` and `acceptance`. All its paths are absolute.
The typed host witness contains the terminal tick, score, winner and six actor
rows with equipment and individual points. The runner creates the device
directory and writes a receipt with `version: 1`, the exact `room` and
`status: completed` on success. The acceptance subprocess uses the report,
ZIP and capture, writes its receipt with `status: accepted`, and returns zero
only on acceptance. It can write compact evidence to an `evidence` directory
adjacent to `acceptance.json` for retention. The device adapter is responsible
for its own exclusive device lock and must not leave background device work
after it exits.

Use `--adopt-job PATH` once to record a previously run device adapter trial.
The job must be under the same output root and have a final device receipt.
The host revalidates the exact ZIP and typed witness and runs the independent
acceptor without launching the device adapter again.

A single locked output root keeps `progress.json`, deduplicates UUIDs after a
restart, and preserves complete failed attempts. An interrupted attempt stops
the queue for review even if the phone appears to have finished. After resolving
it, pass `--acknowledge <failed-room>` to continue with a different item. Successful
runs preserve receipts, typed expectations, first and last HUD frames, both
terminal frames, chunk-access and restore evidence when supplied.
`--keep-accepted` retains the full capture. Total and per-job quotas plus a
disk free-space floor apply at job boundaries, and an over-budget job is
retained and stops further launches. Runner capture is bounded independently during the job. The outer
`--device-timeout` defaults to 30 minutes to include staging, an ordinary
carrier match, full playback and restoration; each in-game observation
has a separate shorter limit.

A failed job writes `failure.json` and exits nonzero. Optionally,
`--failure-callback <trusted-local-script.py>` starts a Python callback with that
file as its only argument. The host records the claim before launching it, logs
output in the failed job, and gives it one attempt even across restarts. If a
process stops between claiming and launching, inspect the claim manually.
The callback can notify a local operator or run a local diagnostic limited to
saved evidence and first-party source. It must not operate the device, replay
the failed input, restart this campaign or send reports externally. A local
callback does not by itself send a message to an already open Codex chat.

For an active terminal session, pass
`--failure-callback scripts/report_native_replay_failure.py`. This built-in
handoff writes a local summary in the failed job's `failure-callback.log`.
The foreground process also returns nonzero. An active operator watching
that process can take the saved receipt into the current conversation. This
configuration starts no model on either the ordinary path or the handoff.

For unattended, failure-only Codex triage, use
`--failure-callback scripts/diagnose_native_replay_failure.py --callback-timeout 1200`.
Set `OH_NATIVE_REPLAY_CODEX_EXE` to an absolute native Codex executable and
`OH_NATIVE_REPLAY_TRIAGE_WORKTREES` to a precreated local folder for diagnostic
checkouts. This callback starts a detached worktree at the controller's
revision and requests `gpt-6.2-sol` with workspace-write sandbox, shell network
disabled and no approval escalation. It supplies only room, seed, phase and
the local evidence directory. It leaves any repair in that worktree and logs
failure if the local CLI, credentials or model are unavailable. The model may
read relevant excerpts under that directory. It does not receive full private
logs as prompt content. Use the local handoff for a failure already assigned in
an active conversation.

### Windows device adapter deployment

The repo's `native_replay_runner.py` uses Python 3.11 and Pillow. It submits
normal UI requests to a separately started, authorized local device controller.
Set `OH_NATIVE_REPLAY_QA_ROOT` to the controller's QA directory and install the
same-signed replay picker build on the test phone. Keep the ordinary LAN Blitz
host running with its read-only `platform.sqlite` one directory above QA.
Use the controller's own exclusive device session. Keep other device clients
and manual UI interactions out of that session while a job runs.

The first deployment uses the existing `passive_game_crash_collector.py` and
its local `adb_match_qa.py` dependency in the QA directory. The controller owns
all device I/O. Start it from that directory once, before the campaign, and
retain a single instance. The controller and device owner must support the
job staging flow and the normal match/replay observation commands. Its
mailbox and profile assets live in `passive-game-crashes-20261124` within QA:
`ui-linear-home.png`, `ui-qa-mode.png`, `ui-qa-solo-screen.png`,
`ui-qa-difficulty.png`, and `ui-linear-pick-screen.png`. These are
layout witnesses for this 2340×1080 LAN client fixture. The shared mailbox
must be empty before launch. The runner stops if the observed layout,
host idleness, exact document, room or result cannot be established.

Run the orchestrator with the repo's `scripts/native_replay_runner.py` and
`scripts/check_generated_native_playback.py` as adapter and independent
acceptor. The acceptor also needs Pillow and its versioned visual profile.
A completed device receipt records actual UI/PNG evidence. An acceptance
receipt separately reports the checks it could establish. Keep the external
controller log and the failing job directory if the run stops.

For the two witnessed landscape orientations the native content viewport is
2250×1080 with a 90-pixel black side inset. The runner measures the inset
before comparing native template regions or converting native tap coordinates.
The acceptor reads HUD and scoreboard pixels in a common coordinate space.
Raw evidence PNGs stay untouched. Android accessibility bounds are already
physical coordinates. Unknown viewport geometry stops native coordinate taps.
Use `HALCYON_QA_VISUAL_FIXTURE_DIR` to run the archived orientation and results
checks alongside the synthetic geometry tests.

For a fresh long-lived launch, run the host command in a detached Windows
process with separate stdout/stderr logs. Create `pause-requested` in the
campaign output root to pause at the next job boundary. A pause preserves
the current capture and never interrupts a native match or replay. Clear the
request before restarting from the same output root.

On a device with the opt-in replay HTTP build, the device operator can make its
port 17851 available on the host loopback and load the app-generated bearer
into a private host file. Set `OH_NATIVE_REPLAY_API_TOKEN_FILE` to that file
for both the exclusive controller and the campaign runner. The Python adapter
uses curl with the bearer in its stdin configuration. It uploads only the
already verified ZIP and confirms the exact SHA, room, terminal tick and
chunk count. The collector still requires a recognized native carrier
settlement and its matching current recording before preparing the native
replay. The acceptor keeps the API receipts alongside raw HUD/terminal
screenshots and requires actual native reads, a stable game PID and restored
files before acceptance. Without the variable, the ordinary picker workflow
remains available.

After each newly staged archive, the adapter starts a fresh game process while
the match database is idle. A package-scoped stop and normal launcher start
is intentional and happens before the game opens a carrier room. The job
keeps the original and observed PIDs in `intentional_session_restart`. The
new PID must remain stable from the real lobby through playback and restoration.
This isolates each independent replay from the previous playback session.

An older runner may stop on a visible Blitz draft because its Start Game button
pulses. The current runner checks the button text, checkmark and border at the
observed screen inset. If that specific older draft check failed and the same
room is still waiting on the draft screen, the operator can put the same job
in a fresh output directory and use
`native_replay_runner.py --job <new-job.json> --resume-draft <old-device-result.json>`.
The archive hash, already staged copy, only active carrier, and unchanged game
PID must agree. This option does not queue another match. Run the independent
acceptor with the new job and retain the prior failure receipt.

After independent acceptance, the runner retires only audited mailbox replies,
screenshots and frame-copy directories named by that job's controller replies.
It also asks the lock-owning controller to remove that job's own staged copy
from the dedicated transfer folder, with a hash check. The original recording,
other cache files, other device downloads and earlier failed jobs stay in place.
The host accounts for uniquely named runner artifacts in the shared controller
directory when reserving room for another run. If cleanup cannot be verified,
the campaign stops and keeps the completed job's evidence.

To validate a corrected exporter on a specific previously failed ordinary
room, use a fresh output root with `--room <UUID> --different-from <prior SHA-256>`.
The host regenerates and independently verifies the replay from the original
authoritative corpus. An unchanged bundle stops before any device command.
The previous failure's immutable receipts and queue history stay in their
separate output directory.

A stopped device job writes `device/failure-context.json` with the last
verified phase, expected and observed PID, and the same-package Android
exit census limited to the job's time interval. The context also preserves
the last passive sample when available. An unavailable PID or phase is
explicitly unknown. A PID change during the ordinary carrier match remains
a carrier failure even though a different replay ZIP was already staged.

### Passive native crash evidence

The deployable controller uses `scripts/passive_game_crash_collector.py` and
`scripts/native_crash_evidence.py` alongside the configured local device
helper. It keeps unfiltered stdout in bounded memory. It atomically spools
only crash fields with an explicit game PID and package, or with a
time-correlated known game exit. A debugger can emit those fields under a
different writer PID. The late exit census attaches the spooled lines to the
event even if the collector restarted or the event was already watermarked.
A filtered bugreport is a fallback when a real exit occurs. A newly acquired
temporary report is discarded after extraction; prior user artifacts stay
in place.

Crittercism native reports may contain a binary minidump or a Base64 native
record. The collector reads bounded metadata and checks the standard process
ID and capture time against the matching exit. It saves only the exception
code/thread, ABI and module-relative exception address when available, along
with typed results for inaccessible, empty or unusable sources. It discards
raw dumps, memory, breadcrumbs and unrelated package logs.

Run the independent archived-evidence regression with
`HALCYON_QA_VISUAL_FIXTURE_DIR` set to the existing controller evidence directory.
The fixture from the carrier SIGSEGV has PID/time/signal evidence but no
native stack. Synthetic writer-interleaving and minidump tests demonstrate
the parsing contracts without producing a new device crash.

When the signed game exposes its own `ApplicationExitInfo` summary, the host
controller checks its exact package, PID, exit timestamp, reason and status
before retaining an event's `app-exit-metadata.json`. A matched trace filename
must have the bound PID and timestamp, a bounded length and the declared
SHA-256. The default receipt verifies the trace and leaves the bytes in app
storage. Local full retention is opt-in through
`OH_NATIVE_REPLAY_RETAIN_API_TRACE=1` and stays in the event folder. A small
background poll rechecks history at bounded intervals on a normal game
process start. The failure sidecar points only to the matching event folder.

A directed replay regression can reuse a preserved transfer copy only when
the archive is independently pinned and its controller ownership and
on-device hash match. That attempt has no authority to remove the earlier
copy. New jobs publish an owned, expiring priority marker. This yields
collector background work to active UI operations without leaving future
native diagnostic requests disabled after a runner exits.

When an app-owned native protobuf is available, the host verifies its digest
and projects Android 13 AOSP Tombstone identity and crashing-thread fields
into the receipt. It keeps the signal, bounded abort text, relative exit
time, and up to eight frames with module basename, Build ID, function and
module-relative PC. Registers, process mappings, memory and unrelated
threads are skipped. The source contract is
[Android 13 AOSP debuggerd Tombstone schema](https://raw.githubusercontent.com/aosp-mirror/platform_system_core/android-13.0.0_r1/debuggerd/proto/tombstone.proto).
