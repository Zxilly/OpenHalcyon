# ARAL item activation evidence

Seven archived ARAL streams contain 150 server-to-client `0448` records,
66 server-to-client `044A` records and 218 server-to-client `044C` records.
There are no client-to-server `0448`, `0449`, `044A` or `044C` records
in these streams. All 218 activation actors are other seats from the
captured client's perspective.

The inventory audit keys records by actor and instance. A `043D` grant
names the actor, item template and instance. A `044B` changes the actor's
visible holdings. A `044D` names an actor and an instance, with removal
tracked separately by `044B`. The four observed server sell notices all
reference a historical grant for the same actor. The grant has no slot
operand. The two slot bytes in `0438` carry separate information.

All 218 activations resolve to a live handle when the ledger tracks
stack counts. The [shop records](aral-shop.md#stacks-and-consumption)
contain 30 additions to existing stacks. A partial removal leaves the
handle usable. Twenty Scout Trap and three Flare activations follow such
a removal by 4.28–112.45 seconds. A consumed final unit releases the
handle. An older grant alone cannot authorize another use.

| Correlation | Observations |
| --- | --- |
| `0448` instance to `044C` | 142 of 150 records are followed within 250 ms by a same-instance mode-2 activation. The instance alone can match multiple actor inventories. In 142 of 150 cases it has multiple currently recorded holders, including 66 cases with all six seats. |
| `044A` word at +12 to `044C` | All 66 are followed within 250 ms by a same-instance mode-1 activation. One has two temporal candidates. The first and third words in `044A` exactly match the first candidate's position at `044C` +12 and +16 in 63 of 66 cases. |
| Vision Totem item template 526 | All 48 observed activations are followed by a compact spawn of entity template 392 carrying the activating actor reference at +112, at the same recorded segment timestamp. The spawn's X/Z exactly matches the mode-1 position in 30 cases. The other 18 differ by about 0.02–3.62 units. |
| Scout Trap item template 495 | All 29 observed activations have a compact spawn of entity template 388 with the same actor reference at +112 and the same recorded segment timestamp. This includes the 20 activations after a visible inventory removal. |
| Flare and Flaregun | All 18 point projectiles land as independent template 389 actors. The actor receives effects 301 and 61 from the firing hero. |
| Healing Flask item template 457 | All 62 mode-2 activations immediately precede effect 259 and a barrier grant. The 53 uninterrupted uses have 17 self-heals each. Death interrupts the other nine. |

The local delivery metadata independently identifies the vision item
templates and spawned entity templates. These records establish the
observed spawn and its owner reference. The [item codecs](../crates/protocol/src/packets/combat/items.rs)
retain all original words and mode-dependent fields. The [placement excerpts](../crates/game/src/modes/aral/fixtures/clamped_placements.tsv)
include two cases where the witnessed aim extends beyond the item's
range. In game 00 the last caster position places a cam aim about 7.56
units away and the result at 7.5. In game 01 the Flaregun aim is about
15.09 units away and the result at 15. The native relay preserves all
three aim coordinates in `044A`. The host clips the horizontal vector
to range for `044C` and for the flare's `040E`. The player API continues
to reject out-of-range points. The third mismatch and the 18 differences
between cam activations and final spawns still need a reliable caster
position and terrain model.

The second word of `044A` is the original aim elevation. Among the 66
[requests](../crates/game/src/modes/aral/fixtures/placements.tsv),
15 carry positive zero, 24 a nonzero magnitude below `1e-6`, 12 exactly
`3d192e1f` and 15 other values. The [field comparison](../scripts/protocol_parity_fields.py)
labels even the smallest nonzero heights `elevated`. The zero counts
are 9 of 48 for Vision Totem, 1 of 5 for Flare and 5 of 13 for Flaregun.
All four requests in match 02 carry zero, including three cameras and
a Flare. Other players use the same items with nonzero elevations in
the same parts of the lane.

All 18 Flare and Flaregun projectiles copy this word bit for bit to
`040E` +12, while +8 and +16 match the final `044C` X/Z. The
[flight excerpts](../crates/game/src/modes/aral/fixtures/flare_heights.tsv)
show both zero and nonzero elevations. The clipped shot in match 01
also preserves elevation. No item or position rule explains the choice
of zero. [Automated placement](../crates/game/src/modes/aral/item_actions.rs)
without a native vector uses the map elevation and can therefore differ
from the witness distribution.

## Instant items and cooldowns

The eight `0448` records without a matching activation in the following
250 ms all repeat a handle activated 37–197 ms earlier. In game 00
#74469–74485 the only remaining owner of 2004 has just activated Atlas
Pauldron. At #71182 the matching Crystal Infusion had already been
consumed at #71150. A button record carries no actor ID. These witness
streams establish neither the sender of each repeated press nor a
private rejection message. The simulation rejects a spent handle or a
cooling item without applying another effect.

The [instant-item excerpts](../crates/game/src/modes/aral/fixtures/instant_items.tsv)
contain 31 boot sprints and six manual infusions. Each starts with
`0448`, untargeted `044C` and a self-applied `043E`. The activating player
already supplied the press. Eligible witnesses receive all three frames.
The simulation keeps active sprint durations separate from the permanent
boot effects and stores the remaining cooldown with the held item.

| Item | Uses | Sprint effect | Duration | Base cooldown |
|---|---:|---:|---:|---:|
| Sprint Boots | 9 | 278 | 2 s | 150 s |
| Travel Boots | 5 | 279 | 2 s | 90 s |
| Halcyon Chargers | 17 | 281 | 3 s | 45 s |

The original Rise replay chunks contain 130 Vision Totem cooldown
registrations with two charges and 150 seconds, 130 Healing Flask
registrations with one charge and 120 seconds and 13 Sprint Boots
registrations with one charge and 150 seconds. The seven ARAL witness
streams contain no matching `0428` updates for these three keys.
Owner-only cooldown traffic in the original ARAL client remains unverified.

## Healing Flask

The [uninterrupted excerpt](../crates/game/src/modes/aral/fixtures/flask_pulses.tsv)
preserves game 01 #15324–15970 for actor 1502. It includes only the
Flask records. Other effects can heal the same actor or replenish energy
within the same received segment. The actor starts at level 5 with 608
maximum energy. The five-second self-application (`043E`, duration bits
`4500`) grants 255 barrier. No damage reaches it. Packet #15969 removes
all 255 before the last 18-point heal at #15970.

| Update | Order and operand in the seven streams |
|---|---|
| Barrier | All 62 uses start with a signed `041D` addition on resource 4. The base is `115 + 35 × (level − 1)` at activation. |
| Energy | 41 users have an energy maximum above zero. One dies in the activation segment (#31260–31298 in game 01). The other 40 uses yield 641 positive `041D` additions on resource 2. The first is in the activation segment. The amount is `max energy × 0.3 × 0.3 / 5`, with the maximum fixed at activation. |
| Healing | 983 self-sourced `041E` records have presentation word 5, type 0 and critical flag 0. Each pulse uses `(200 + 25 × (current level − 1)) / 5 × 0.3`. All 601 paired pulses deliver energy before healing. |

The host gives a living actor the first energy pulse on its next turn,
then both resources at 300 ms intervals through 4.8 seconds, followed by
a full heal pulse at five seconds. The first observed heal arrived
183–338 ms after activation. Received segments cannot identify exact
server tick boundaries. Health and energy are capped at their maxima.
The client receives the full pulse and combat statistics count only
health actually restored.

Ten activations span a level change. In game 01 #9916–10959 the first
four heals give 16.5 and the next thirteen give 18. Energy stays at the
level-4 rate. Four uses start with Mortal Wounds and seven see the
recovery modifier change during the effect. In game 04 #6847–7676,
two heals of 16.5 precede ten of 11.055 and five of 16.5. At #14458
the existing wound reduces both the level-5 grant to about 170.85 and
the first six heals to 12.06. Three uses have Capacitor Plate. In game
00 #13064 the 15% bonus gives 293.25 barrier and 20.7 per pulse. The
simulation applies the signed recovery adjustment to each base amount.
Simultaneous Plate and Mortal Wounds were absent from these uses.

### Rise bot uses

The [Rise witness](../crates/game/src/modes/aral/fixtures/rise_items.tsv)
records two allied bot uses, #6011 and #23984. Both start directly with
`044C`, effect 259 and a 115 barrier. Neither has a relayed `0448`, a
Flask `0428` for the witness or a terminal buff mutation. Actor 1516
has no energy pulses and heals for 12 seventeen times. Its unspent
barrier expires immediately before the last heal at #6836.

Actor 1518 starts with 950 maximum energy. All 17 energy pulses keep
the same operand (`4188ccce`). Level 2 at #25361 follows heal 14.
The last three heals increase from 12 to 13.5 (`41580001`). Independent
damage spends the barrier. The [room regression](../crates/game/src/modes/aral/item_rise_fixtures.rs)
checks both streams and the `048A` timer groups at #6469–6471 and
#41107–41109. Sprint Boots, Vision Totem and Healing Flask appear in
that order. Only the Flask has a running timer and zero charges. The
test rounds its remaining time to the nearest simulation tick.

## Team items

The [team item excerpts](../crates/game/src/modes/aral/fixtures/team_items.tsv)
preserve 78 server messages from 11 activations. Each starts with a self
press, a mode-2 activation and a compact self-reveal (61, duration bits
`4066`). Effect and projectile IDs come from the match-wide allocator.

* Fountain of Renewal (487) gives the caster a three-second 270 immediately
  on all five uses. In match 00, each use also launches two tracked
  projectiles (`040D`, operand 36, value zero). The caster occupies both
  leading slots. Each ally gets its own caster-sourced 270 at arrival.
  The two observed intervals were 390 and 401 ms between received segments.
  Simulation uses the item table's 500 ms travel time.
* Atlas Pauldron (498) has three uses and two visible hits. Each hit starts
  a four-second 295, followed by `041C` changes of −0.5 to attack speed
  (15, layer 2) and −0.3 to weapon damage (13, layer 1). Both use source
  `ffffffff` and reverse in the same order. The simulation samples range
  and debuff immunity at the 800 ms table delay. Received segments were
  about 699 and 588 ms apart. The captures do not establish exact server
  tick boundaries.
* War Treads (497) gives 282 for three seconds. Both activations have five
  non-hero recipients followed by two heroes. The simulation includes
  allied lane minions, accounting for seven of the ten non-hero grants.
  In match 04 at #94359 an allied Scout Cam (392) also receives 282.
  The host emits the marker to recipients who can see the camera and
  know its source, leaving its position and health unchanged. The two
  remaining recipients are template-378 indicators. Their lifetime
  and the conditions for including them in the cast remain unresolved.
* Crucible (488) gives each of two recipients a separate 268, a 600-point
  `041D` barrier and 18, both effects lasting 1.5 seconds. The two `0446`
  timeouts name each recipient's original 268. The witness tracks the
  effect by recipient to avoid retiring a newer effect on the same hero.

## Extended applications at match opening and on purchase

Across seven ARAL matches, 741 of the 17,018 extended applications (`043F`) arrived before the initial six `041F` game-mode variables. Each opening contained 103–112 applications. Definitions 194, 198 and 204 each appeared exactly once on every tower (70 applications per definition), always self-sourced, with duration bits `bc00`, one stack and four zero words. Those three definitions never appeared again as extended applications. Their effect names and the tower properties they control remain unresolved. On all 42 opening hero seats, definition 255 had first extra float 15. Its 1,122 later applications had fresh actor/instance keys; in a window of three adjacent actions either side and 120 ms there was no matching stat-6 gold record on the same actor. A literal 15 is insufficient to identify this effect with ARAL's gold income.

For the 50 verified Idris B and Lorelai A/B/C releases, no extended application to the caster or cast target appeared within the next 31 records and 120 ms. Two shop effects have a stronger association. All five Serpent Mask grants were followed by self-application of definition 305, and both Eve of Harvest grants by definition 307. Every application carried a new instance, half-duration bits `bc00`, an initial stack count of 800, four zero words and four zero suffix bytes. The delivered items both declare CAP_MIN 400, CAP_MAX 800, RECHARGE_TIME 120 and OMNI_VAMP 0.15. An independent analysis of the Serpent controller also identifies definition 305 and an initial stack operand taken from CAP_MAX. It distinguishes a separate conditional capacity-backed contribution from the base 0.15 coefficient. [Serpent control and selected native callbacks](https://github.com/TurnaboutHero/vainglory-replay-decoder/blob/f4743be743564e3aadef1566499fe25d9d0f9ffc/vg/docs/stat_stacking_2026-10-16/02_LIFESTEAL.md)

The [seven receipts](../crates/game/src/modes/aral/fixtures/equipment.tsv)
include the compact controllers 306 and 308. After each extended
declaration of 800, the first `0443` gives the current capacity. Observed
levels 6, 9, 10 and 12 start at 581, 690, 727 and 800. The host interpolates
400 to 800 across levels 1–12 and rounds down. Each second it reports
the capacity, including unchanged full values, and restores the whole
part of the level cap divided by 120. Reconnect declares the meter and
its current count once. Selling the last copy stops the updates.

Game 06 #21729–31 shows 101.25 damage, a drop from 581 to 480 and 40.5
healing. The next pulse at #21776 restores four. In game 02 #26452–64
two simultaneous hits of 170.07 and 24.53 take the same opening value
618 to 448 and 594 respectively. The next pulse reports 599. The host
uses the opening balance for each hit in the same tick.

The [health sequences](../crates/game/src/modes/aral/fixtures/vamp_cap.tsv)
from games 02 and 00 separate the base heal, the bonus paid by the meter,
and the health actually restored. Indices here are zero-based. Before
Ringo takes any damage in game 02, his 112 damage at #4306 produces
a heal of 11.2. Lance also receives the flat 30 HP last-hit display at
#4442, #4749 and #5255 before his first health loss. The flat heal
names Lance as the source. His 4.5-unit spear uses the melee rate.
The subsequent vamp at #4444 uses the
sentinel source. Neither type adds healing credit at full health.

The 2% map pulse at
#26304 fixes Amael's deficit at level 7, with 200 bonus health and 1942
maximum health. Applying subsequent HP writes in order gives the following
two contacts with Lance. Both carry a weapon operand of 170.07083.

| Attack | Amael HP before hit | Lance missing HP | Serpent count | Positive `041E` | Float bits |
| --- | ---: | ---: | --- | ---: | --- |
| #26615 | 1287.5869 | 3.5107422 | 599 → 585 | 29.021368 | `41e82bc3` |
| #27600 | 133.83624 | 8.959961 | 91 → 56 | 29.035398 | `41e8487f` |

The bonus uses the opening deficit. It pays 25% of the eligible damage
up to the remaining capacity and the wearer's missing HP. The meter
spends the integer part of the bonus divided by 0.25. The lethal hit
therefore spends 35 points. Adding 15% of the
133.83624 HP lost to 8.959961 reproduces the displayed amount bit for
bit. Only 8.959961 HP enter Lance's health and healing ledger.

In game 00 the map pulse at #76212 and subsequent HP writes put Varya
13.224731 HP below full before two crystal hits at #76627–34. Both use
Eve of Harvest's opening capacity of 202. The first reports 159 and
heals 17.29934, already enough to reach full HP. The second reports
150 and heals 21.658161, including the same opening deficit. The
displayed values match `418a650e` and `41ad43ea`. Simulation keeps a
separate opening sample per meter for the tick. The two updates set
absolute counts, and only the first heal increases Varya's HP.

### Barriers and Vampirism

The [barrier sequences](../crates/game/src/modes/aral/fixtures/vamp_barriers.tsv)
contain thirteen positive impacts from four original games. The base
rate applies to damage up to the victim's opening HP, including damage
absorbed by a barrier. The matching pool samples the damage before that
HP cap. The samples with unshielded overkill also run into the wearer's
missing HP or available capacity, so they do not isolate the pool's
overkill behavior.

| Game and records | Barrier | Observed healing |
| --- | --- | --- |
| 00 #71571–71653 | Lance grants Lyra 2686.515 | Idris deals 39.75869 and 149.22762 crystal damage. Eve reports 694 and 584 from the same 733 opening balance. Between them his 0.48564 weapon component heals 0.072846. |
| 00 #88293–88399 | Alpha's Termination Protocol sets HP to 1 and adds 1000 barrier | Varya's 56.85355 crystal hit spends all six remaining Eve points and displays `1 × 0.15 + 6 × 0.25 = 1.65`. Two subsequent crystal hits each display 0.15. |
| 02 #28343–28438 | Inara uses a 325-point Flask | Glaive deals 239.66249 before and after the Flask. Both attacks grant 411 after contact. With Barbed Needle and two then three previous stacks, the heals are 29.71815 and 32.5941. |
| 04 #93520–93599 | Ardan grants Karas 777.5 | Rona's 267.85446 weapon hit spends all 98 Serpent points and heals 64.67817. Her crystal hit heals 4.199967. |
| 07 #52586–52776 | Varya uses a 360-point Flask | Caine deals 221.58936 into the barrier and 246.63937 through its remainder. Both heal at 10%. |

The [damage and healing records](../crates/game/src/modes/aral/fixtures/vamp_hits.tsv)
show that the ordinary Vampirism rate applies to weapon, crystal and
true damage. Book of Eulogies gives 5%, Barbed Needle and Poisoned
Shiv give 10%, and Serpent Mask and Eve of Harvest give 15%. The
highest rate applies once to each eligible hit on a hero or lane
minion. The independent Book heal for killing a minion uses the hero's
own ID as source. That 10 or 30 health appears before the lethal hit.
The percentage heal follows it and uses source `ffffffff`. Even at full
HP the displayed operand can be positive. Ringo's first observed 112
weapon hit in 02 #4306–07 is followed by 11.2 before he has taken any
damage. The simulation publishes an equipment event for that amount
and emits a separate ledger entry only if health increases.

Each of the 121 observed Serpent Mask weapon hits on heroes has a
corresponding capacity update. Its 29 crystal and three true hits on
heroes have none. For Eve of Harvest all 168 crystal hits on heroes
have updates. Its 61 weapon and two true hits have none. The host
applies the extra 25% only to the damage school that spends the pool,
including the crystal component of Alternating Current. None of the
159 observed hits on structures across these two items produced a
percentage heal.

Every one of the 1,831 `0443` stack updates in the nine-stream inventory joined to a prior application by (target actor, buff instance). They covered 14 definitions. Serpent instances accounted for 593 updates with values 0–800, including 187 repetitions of the current count. Eve instances accounted for 558 updates with values 0–733 and 216 repetitions. The typed reader `Message::buff_stack()` exposes the unsigned absolute count at +8 and retains the original suffix. Its writer accepts the native 12-byte body or the observed 14-byte form. The existing `Fields::ActionWords` projection remains available.

## Warmail

The four [Warmail grants](../crates/game/src/modes/aral/fixtures/equipment.tsv)
at 00 #4523, 00 #93150, 07 #36048 and 08 #11409 each add 30 armor and
30 shield. Lyra's pair of −30 attribute changes at 00 #63298–99
precedes her Fountain of Renewal purchase. Until that upgrade or the
end of each recording, the four owners receive 72, 0, 8 and 48 hits
from enemy heroes respectively. None has a corresponding sentinel heal.

At 00 #10597–10600 Alpha hits Lyra for 71.4629 weapon and 125.3557
crystal damage. Each hit pays Alpha 10% vamp. At 08 #15363–64 Gwen
hits Skye for 77.951775 weapon and 82.960526 crystal damage. Both
owners survive, with no preceding barrier grant and no return hit or
heal in the next 300 ms. The ARAL rule applies the two defenses only.
Other modes retain the existing 1.5-second retaliation rule from the
catalog. These four ARAL purchases give no evidence for other modes.

## Lifespring

The seven streams contain seven applications of controller 300 on
Lifespring, Fountain of Renewal or Pulseweave. One lasts only until a
component upgrade. Across the controller windows, all 3,197 HP updates
use `041D`, resource 0, additive mode and flags `[1, 0]`. They also include
ordinary regeneration and a separate map effect.

The [HP excerpts](../crates/game/src/modes/aral/fixtures/lifespring_pulses.tsv)
show how to distinguish them. In game 00 actor 1505 receives 18.85239
at #79465 and 49.896 at #79503. The missing HP inferred from the item
pulse, `18.85239 / 0.0075`, less that pulse, agrees with `49.896 / 0.02`.
The same calculation in either order identifies 537 distinct item pulses
on living heroes. The host applies half of the configured 1.5% per second
every 500 ms, starting on the first turn after receipt. The five-second
combat lockout skips pulses and preserves that schedule. Upgrades install
a fresh controller. Multiple eligible items grant one pulse.

When both controllers fire together they sample the same missing HP.
In game 04 Rona's first pair at #75343 and #75351 gives 11.48299 and
30.62131, both from a deficit of 1531.06543. The next pair uses
1488.96118. Her 9.95 base update at #75495 also affects the third pair
at #75530 and #75534. In game 04, 112 pairs on living heroes sharing a
segment timestamp have this ratio. The item precedes the map in 108 of
them. The host follows that order.

In the four reversed Rona pairs at #80703–80893, both writes still use
the opening deficit. Replaying either order, including 9.95 base HP at
#80774, takes the mirror from 2703.27734 to 2808.71265 HP. Rona's item
write at #80625 already follows Blackfeather's 100 ms resource update
before the cannon hit at #80683. Ardan's item still precedes the map at
#80699, while Rona's follows it at #80705. Six more reversed pairs occur
during death. The trigger for these ordering changes remains unresolved.

No positive HP update in those windows is smaller than one. Eight
consecutive low-health-deficit map pulse pairs retain a ratio of 0.98,
consistent with skipping the intervening sub-unit item pulse. The host
uses one HP as the minimum. The captures do not determine rounding at
the exact threshold.

Between death and respawn, 503 HP writes match 0.75% of maximum health.
All belong to holders of effect 300. A separate 2,760 writes match 2%
and occur on heroes without this item as well. The item code emits only
its own 0.75% writes. In game 04 actor 1501 dies at #61742, receives
controller 300 at #62198 and immediately gets 25.9731 at #62200. The
150 HP increase at #62251 changes subsequent writes to 27.0981. The
hero stays dead until `0432` at #67267. These updates leave simulated HP,
the recipient's mirrored HP and healing statistics at their pre-pulse
values. Reconnects and replay checkpoints restore the current dead state.

## ARAL health regeneration

ARAL grants controller 123 at spawn. Across the seven games, the first
2% pulse following each of 72 observed deaths arrived 5.03–5.67 seconds
after the hero's last exchange of damage with another hero. Excluding
controller 300, 4,724 of 4,725 candidate 2% pulses on living heroes fell
at least 4.9 seconds after such damage. Of those candidates, 3,043 fell
within 4.9 seconds of combat with a nonhero. The host pauses both heroes
for five seconds after a damaging hit. Attacks involving only one hero
leave the 123 schedule intact. The captures do not settle whether a fully
absorbed hit should interrupt this effect.

The [HP excerpts](../crates/game/src/modes/aral/fixtures/hero_regen.tsv)
show the two clocks. ARAL 06 #11524 and #11557 restore 8.390936 and
8.223118 HP to Vox. His base regeneration adds 5.95 at #11571 before
his gold and XP. The next map pulse is 7.939654 at #11599, matching
`8.223118 × 0.98 − 5.95 × 0.02`. This relation holds in 4,028 of
4,030 isolated pulse pairs when intervening base regeneration is included.
The host samples 2% of missing HP twice a second and skips amounts below
one HP. It schedules these pulses 100 ms and 600 ms before each ordinary
income tick, using the loading phase. The median observed offsets for
fallen heroes without a Lifespring purchase are 100.45 and 602.95 ms.

Once income starts, 5,993 ordinary base regeneration increments and
3,917 Varya increments immediately precede the same hero's gold and XP.
Varya receives one tenth of the per-second rate every 100 ms. Game 00
#7315–7317 and #7343–7345 both carry 0.374 HP, 1.5 gold and 0.18 XP.
An `f32` fused multiply-add for level growth and multiplication by
`0.1_f32` for Varya reproduce all 9,910 base HP operands bit for bit.
Base regeneration also runs before the first income payment. It stops
during death. The 2% map pulse continues as a display update until
respawn. In game 04 #62438 this update is 72.2616 HP, alongside
Lifespring's independent 27.0981 HP writes.

In game 00, #45593 implies 49.894 HP still missing after the map pulse.
The next twelve base updates through #47715 each carry 4.46. The host
keeps that full operand on the wire and caps HP after each update, before
any further hit in the same frame. A replay seek through fog also limits
the last observed HP to the current public maximum. The 42 original hero
openings have zero flat and percentage HP bonuses. All 63 observed
`041C` HP modifiers are additive changes to the flat layer.

## ARAL energy regeneration

In the [energy excerpts](../crates/game/src/modes/aral/fixtures/hero_energy.tsv),
Ringo first spends energy at #3374 in game 04 and receives 8.3025 at
#3452, before income starts. After the first payment the order is base
HP, gold, XP, energy and level. All 91 energy writes immediately before
`0434` use the old level. Only 0.185 energy is missing at #6668, yet the
wire still carries 8.3025. The host caps the resulting balance.

Across seven games, 3,993 ordinary and 5,095 Varya energy payments follow
the recipient's periodic gold and XP. All 9,088 operands match bit for
bit when base regeneration uses the same fused level calculation as HP.
The host adds the flat item rate and multiplies by
`1.0 + f64::from(0.35_f32)` in double precision. It rounds the result
to `f32` before applying Varya's `0.1_f32` multiplier.

The level increment scales with the fraction of the equipped energy
pool remaining after regeneration. In game 01 Reim spends 65 and 40
at #15211 and #15293. He gains 10.1385 at #15378, then his maximum
increases from 558 to 580. Two further casts cost 40 each. The scaled
balance reaches 579.72 at #17596 and fills at #17722. A flat increase
of 22 would suppress the last payment.

Simultaneous Healing Flask and natural recovery use the opening energy
deficit. The flask precedes the income pair in 136 of 138 matching
segment timestamps. The host follows that order. The two exceptions
in game 00 are #38445 and #89330. In game 08 Ylva receives both 6.984
from the flask at #18630 and 4.941 after XP at #18639 even though the
flask alone fills the pool. Game 04 #37854–37872 and game 06 #8935–8953
show the same behavior. Reconstructing balances from recorded debits,
other credits, equipment and respawns predicts the presence or absence
of a natural energy write after all 18,927 periodic income pairs.

Of the 9,088 payments, 1,204 occur while the recipient is dead. Game 07
repeats Varya's nominal recovery 180 times at #19890–23242. The host
keeps the energy deficit unchanged until respawn. An equipment upgrade
preserves a full pool during death (game 00 #40709–40721). Purchasing
the first energy capacity while dead leaves the pool empty, as seen for
Idris in game 00 #57725–57817 and Lance in game 02 #19962–20066.

## ARAL transaction witnesses

All 62 archived Healing Flask activations name another hero, comprising 23 allies and 39 enemies. Each mode-2 activation has an all-ones unused target word and zero coordinate words. For 61, an instance-matching `0448` preceded `044C` by at most 250 ms within the previous 30 records. Several inventories share the same instance number. The host emits the pair together for a successful activation bound to an actor and slot. A severely injured bot may use its own available flask on a decision tick. An authorized observer needs an existing actor declaration. A player needs the live world stream, a prior declaration and continued visibility. The actor's own stream receives the regular authoritative healing events.

The four archived sales involve one opponent and three allies. Hourglass, Blazing Salvo and Stormcrown each produced `044D`, reversed the item's modifiers with `041C`, removed the held instance with `044B` (reason 1), then set the actor's absolute gold with `041D` (index 6, mode 1). Stormcrown also cancels both effects 333 and 335 before removal. The host emits all four sale variants. Scout Trap has no modifier reversal. Its owned-instance deployment and limited witness output are described below. A purchase grants the instance earlier through `043D`. Once a stream has the scoreboard hero, [shop transactions](aral-shop.md#purchases-visible-to-other-seats) follow that hero through fog. The owner receives the sale confirmation once. The next simulation tick publishes it to the other participants and authorized observers.

## ARAL vision devices

The home-authenticated player item action endpoint submits these commands to the current room host. Its private context returns the caller’s inventory and exposed enemy cameras visible to the caller’s team. [Player API](player-api.yaml)

A local actor command deploys a held Scout Trap at the hero’s feet or spends a charge on that hero’s starter Vision Totem to place a Scout Cam. All 48 original cam activations used mode 1 with an all-ones target and a matching instance in a preceding `044A`. All 29 trap activations used mode 2 with an all-ones target, two zero coordinate words and a preceding `0448`. Both used `044C`. Instance 2001 belongs separately to each hero. The server allocates every deployed object a fresh world actor ID and records its owner and team.

The server joins the equipped item’s template to its mode and checks ownership, range, inventory or charges before deployment. A camera provides 10 units of allied sight for 150 seconds, becomes hidden after two seconds, and takes five visible enemy hits. The base placement range is 7.5 units. ARAL and Standard Blitz apply effect 1062 after the two starter grants. Their Vision Totem starts with one charge and recharges in 140 seconds. Android capture 147219 shows 134 seconds remaining six seconds after activation. The shortest observed interval between two ARAL uses by one owner was 143 seconds. Rise starts with two charges and recharges one every 150 seconds. A trap grants six units of allied sight, arms after two seconds, triggers within 1.9 units of an enemy hero and detonates 1.3 seconds later. Enemies within 3.2 units are revealed for five seconds. Trap damage falloff and damage school remain unresolved. Sight requires the local map visibility check. A room bounds live devices at 256, with admission checked before spending an instance or charge.

Live witness delivery requires the owner’s prior declaration and current visibility. An opposing seat must also see the placement point. The owner receives the activation result and skips the echoed press. The full-view observer must be authorized and have the owner’s declaration. The 77 archived `03F2` bodies were all 126 bytes with the owner at +112 and a dynamic slot at +116. The two words at +88/+92 had seven session-specific pairs for the cam and four for the trap. The trap used twelve different height values. Sixteen of 48 cam IDs had a later `0430`; no trap had one, and none of the 77 IDs had a corresponding `0431`. The [device projector](../crates/game/src/abilities/hero_wire/scout_devices.rs) assigns a child slot, declares the owner, handles sight and stealth, and distinguishes destruction after a kill from natural expiry. No native client-originated use request was present in these archives.

### Restoring a camera

The [camera 4701 fixture](../crates/game/src/modes/aral/fixtures/aral_scout_cam.tsv)
shows an owner-bestowed aura (287) and later stealth (24) on separate
instances. The live device supplies these controllers on reconnect and
seek. A dead owner's registered hero slot remains sufficient for an
allied camera. The opposing viewer still needs sight of the device.

In a local replay audit, three ARAL matches had 618 duplicate controller
applications across 125 mid-game checkpoints. Two Solo matches had
4,586 across 329 checkpoints. The device snapshot and the recorder's
effect history had both restored the same instances. The
[rejoin tests](../crates/game/src/transport/recording/rejoin.rs) now
check one copy per instance and one absolute HP update, including when
the recording connection misses a cancellation or the camera expires.
The ARAL replay retains compact applications. Solo follows the 34-byte
extended form of all 3,111 checkpoint applications in c65272bb. The
Solo recording establishes this layout for effects in general. It has
no camera checkpoint to compare directly.

### Flare flight and landing

All 18 observed shots use point projectile profile `3e3270a0` and operand
37. The [landing excerpts](../crates/game/src/modes/aral/fixtures/flare_landings.tsv)
preserve the original bodies and packet indices from game 01. At #21370
the projectile is 6717. At #21489 the host declares actor 6736 with
template 389, skin `743d24f8`, and a ground height of 0.04. Its horizontal
position matches `044C` exactly. The forward vector points from the firing
position at #21368 to the landing point. The caster can move during flight.
At #21490–21491 the firing hero applies effects 301 and 61 to the new actor
with independent instances and duration bits `bc00`. The first eight
visibility rows follow at #21496–21503. An isolated `040B` at #22107
removes the actor. None of the 18 landings has a death message.

The observed flight spans 397–506 ms and the landing lasts 5.0–5.1 s.
The host uses the item table's 0.5 s flight and 5 s duration. It reserves
the actor at launch and starts the area at landing. The first visibility
update follows 100 ms later. Game 01 #8656–8679 shows a second update
for brush at 198 ms. Rejoining or regaining sight restores the active
actor, both controllers and current visibility. Only the original cast
spends the charge or consumes a held unit.

Six landings apply untimed effect 66 to an enemy camera. Four cancel
the camera's existing stealth first. Game 01 #3741 exposes a camera
before it hides at #4007. A later landing cancels that stealth at #4846
and reapplies 66 at #4847. In game 07 the exposed camera 3587 stays
without another stealth application for 132 seconds, until removal.
The simulation keeps the device exposed and checks hero sight against
the active area each tick. The item description also specifies permanent
exposure for traps. The six camera distances span 2.40–7.36 units and
the nearest unaffected camera was 10.67 units away. The host retains its
10-unit detection radius. These samples do not establish an exact cutoff
or imply that the unit table's ordinary 6-unit sight range is the cutoff.

An opposing camera with line of sight normally corresponds to the
opponent mask pair `[2, 1]`. One newly placed camera coincides with
`[6, 1]`. The condition for the extra bit remains unresolved. The source
recordings are witness streams. Owner-side rendering of the landing and
the host's admission rule for hidden seats remain unverified on a device.

## Reflex Block (485)

The ARAL host accepts an authenticated owner's instant item press (`0448`) or the player API's `activateReflexBlock` with the owned instance. A successful activation grants a level-scaled 100–600 barrier and blocks new debuffs for 1.5 seconds. Existing debuffs continue. The installed item table supplies the two endpoints and duration. The 90-second cooldown follows the [official 4.5 item changes](https://pt.vainglorygame.com/news/update-4-5-hero-item-balance-changes/).

In seven complete ARAL streams, all four witnessed activations of item 485 carry the same sequence: instant press, untargeted `044C`, three self-applied `043E` effects with consecutive IDs (61 Revealed, 268 Reflex Block, 18 Block Debuffs), with the barrier amount in `041D` immediately before 18. Observed barrier values were 509.09, 600, 402 and 600. Canonical protocol specification §2.1, layouts and the Reflex Block transaction in fixture 03 independently supply the HUD writer form and the representative wire prefixes. The captures show other actors' presses via server relay. The host scopes activation to the owner's item and its current cooldown, skips the echoed button press for that owner, and filters other recipients by declaration and visibility.

Five of six observed 268 instances have matching `0446` timeouts after 1.395–1.496 seconds. Three belong to Reflex Block, two to one Crucible activation. Recording stopped 0.66 seconds after the fourth Reflex Block activation. The other 13 timeouts are for Baptiste effect 936. The host expires the witnessed 268 instance once, for a living actor and only on connections that received its application. The traces establish no separate timeout for 61 or 18. Native HUD rendering and use from a stock client have not been tested for this feature.

## Infusion level updates

The seven ARAL battles contain 15 weapon or crystal infusion declarations
(283/284). Six held-item uses have an untargeted `044C` and a matching
`044B` removal. Nine automatic uses have a self-targeted `044C` in the
purchase receipt and no separate button or removal. Thirteen initial
applications set the new instance's level with `0443` and apply the four
attributes in three groups. The other two renew the same type.

The [four transactions for actor 1503](../crates/game/src/modes/aral/fixtures/infusion_refresh.tsv)
in game 04 distinguish declaration IDs from the source of the bonuses.

| Packets | Observed sequence |
|---|---|
| #48402–48418 | A level-10 Crystal Infusion declares 8477. Its stack and all 12 modifiers use 8477. |
| #64128–64136 | Buying another at level 11 declares 10163. The new level and four single-level increments still address 8477. |
| #72842–72867 | Weapon Infusion grants 11132 at level 12 with all 12 modifiers. A cancellation of 8477 follows, then eight reversals at its level-11 value. |
| #90575–90578 | Another level-12 Weapon Infusion declares 13039. No stack, modifier or cancellation follows for either weapon instance. |

The host renews the 150-second duration on use. A hero level-up alone
does not change an active ARAL infusion. Expiry reverses the two
accumulated groups for connections that saw the original effect.
The captures show no separate natural timeout. The
[regression](../crates/game/src/modes/aral/item_infusion_fixtures.rs)
checks the 56 messages in order and excludes old-source changes for a
late witness that first sees the renewal.
