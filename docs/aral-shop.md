# ARAL shop receipts

The seven played ARAL recordings contain 18 client shop requests for 12
templates. The six initial full hero declarations in each game all carry
2,000 gold in the spendable and cumulative resource slots at +286 and +290.
One seat spent all 2,000 before receiving its first income. The native reader
uses these big-endian floats when the resource mask at +326 is zero.
Positive gold awards increase both balances. A debit affects spendable gold.
[Native gold dataflow](https://github.com/TurnaboutHero/vainglory-replay-decoder/blob/f4743be743564e3aadef1566499fe25d9d0f9ffc/vg/docs/NATIVE_GOLD_TIME_2026-10-03.md)

| Template | Item | Observed debit | Granted 0x041C modifiers (stat, value) |
| ---: | --- | ---: | --- |
| 458 | Weapon Blade | 300 | (4, 10) |
| 459 | Crystal Bit | 300 | (5, 15) |
| 460 | Swift Shooter | 300 | (15, 0.1) |
| 461 | Six Sins | 650 | (4, 25) |
| 463 | Blazing Salvo | 400 with Swift Shooter | (15, 0.2) |
| 473 | Hourglass | 250 | (25, 0.075), (3, 0.25) |
| 475 | Chronograph | 800 | (25, 0.15), (3, 0.75) |
| 477 | Sprint Boots | 300 | none observed |
| 478 | Travel Boots | 350 with Sprint Boots | (0, 100) |
| 505 | Heavy Steel | 1,150 directly, 850 with Weapon Blade | (4, 45) |
| 509 | Alternating Current | 1,800 with Blazing Salvo and Crystal Bit | (5, 45), (15, 0.4) |
| 513 | Stormguard Banner | 600 | (0, 150) |

For a successful player purchase, the server echoes 0x0439, debits stat 6
with 0x041D, removes each consumed instance, grants the new instance with
0x043D, then applies its modifiers. Each component's negative modifiers
precede its own 0x044B removal. The removal carries the instance ID returned
by the original grant and a big-endian u16 flag of 1. The 0x041C records
for these twelve templates use source 0xffffffff, a big-endian float,
a stat byte, layer 1 and additive mode 0.
Other nearby health and energy changes remain independent combat events.

The two-component receipt reversed Blazing Salvo's 0.2 attack-speed
modifier, removed its instance, reversed Crystal Bit's 15 crystal power,
removed its instance, then granted Alternating Current. A subsequent boots
upgrade removed the owned Sprint Boots instance and granted Travel Boots.
The resulting inventory and native gold balances survive a fresh scene on
the same room. The currency baseline and current equipment replace local
state on first visibility. Subsequent gold and item changes apply once.

All seven controlled seats received a repeating 15-gold award at roughly
one-second intervals. Their first awards arrived 30.13–30.98 seconds after
the recorded start action. There were 1,653 same-value hero awards between
recorded death and respawn actions. Visibility and logging limit what one
client records of other seats. The server uses simulation seconds for this
income, including while a hero awaits respawn.

The encrypted six-seat regression buys all 12 templates at an actual
starting pad, checks the actor and affordability gates, earns the late
upgrade through simulation steps, and verifies the reconnecting player
receives the two remaining instances with restored balances and modifiers.
This uses an automated game client. Native shop UI presentation remains unverified.
[Encrypted-room regression](../crates/game/src/modes/aral/shop_tests.rs)

## Rise bot purchases

The [Rise excerpts](../crates/game/src/modes/aral/fixtures/rise_items.tsv)
from `c65272bb` contain 20 starter grants and nine purchases by four bots.
Each hero starts with Healing Flask 2000 and Vision Totem 2001. The
witness sees the bots' spendable-gold debits without a `0439` press.
Stormguard Banner grants 150 health and effect 333. Both Sprint Boots
purchases (#5975–5977 and #38034–38036) grant effect 274 without a
separate flat speed `041C`. The simulation retains the equipped speed.

Actor 1518 buys two Crystal Bits for 300 each and receives separate
handles 2002 and 2003. Sprint Boots and Swift Shooter take 2004 and
2005. The Blazing Salvo upgrade (#38470–38474) spends 400, reverses
0.1 attack speed, consumes only 2005, grants 2006 and adds 0.2 attack
speed. The [Rise regression](../crates/game/src/modes/aral/item_rise_fixtures.rs)
replays the purchases in order with independent funding. This sample
contains no sale, rejected purchase or full-inventory transaction.

## Purchases visible to other seats

The seven room streams contain 342 server `0439` purchase records and 425
`043D` grants. Pairing each purchase to its subsequent same-actor,
same-template grant before the next purchase yields 341 transactions across
63 templates. One Weapon Blade record preceded an infusion purchase without
an intervening Weapon Blade grant. A grant alone does not establish a debit.
The table uses mode-0 stat-6 debits, identifies each removed `044B` instance
by its earlier grant, and compares the ordered equipment modifiers with the
delivered item definitions. The [inventory regression](../crates/game/src/modes/aral/item_actions_tests.rs)
replays the 84 starter grants, 341 purchases, four sales and 150 removals
in match order. It funds each purchase independently to isolate ownership,
handles, stack counts and recipe consumption from unrelated gold income.

The three hero groups come from the local slot in `03E9` and each hero's team
in `03F3`. The 342 orders include 18 by the local hero, 144 by allies and
180 by opponents. All 179 successful opposing orders have grants. The
remaining opposing order is the [declined order](#declined-order). Of the
150 removals, 80 belong to opponents. Opposing items already appear while
the buyers are at their starting pads.

The scoreboard retains a declared hero across changes in sight. Each live
recipient with that hero sees the order and equipment changes in order,
including component removal, resale and rejected orders. Casting a held
item and placing a vision device still use their own visibility checks.
The encrypted six-player test compares each opening transaction with all
five other streams. It also checks a rejected order and restores the
buyer's inventory on reconnect.

The full price is the published combine fee plus the value of each required
component. Each held instance can apply to one branch. A completed branch
takes precedence over its leaves. Two branches can consume two separately
owned copies of the same leaf. The purchase checks capacity after removing
components. Failure preserves the balance, instances and modifiers. First
visibility and reconnection project the authoritative inventory.

| Template | Equipment | Full price | Matched receipts | Observed debits |
|---:|---|---:|---:|---|
| 458 | Weapon Blade | 300 | 11 | 300 |
| 459 | Crystal Bit | 300 | 19 | 300 |
| 460 | Swift Shooter | 300 | 10 | 300 |
| 461 | Six Sins | 650 | 8 | 350, 650 |
| 462 | Eclipse Prism | 650 | 10 | 350, 650 |
| 463 | Blazing Salvo | 700 | 12 | 400, 700 |
| 464 | Sorrowblade | 3100 | 5 | 1300, 2150, 2500, 2800, 3100 |
| 465 | Shatterglass | 3000 | 10 | 1300, 1650, 1950, 2400, 3000 |
| 467 | Oakheart | 300 | 3 | 300 |
| 468 | Dragonheart | 650 | 0 | component definition only |
| 469 | Light Armor | 300 | 4 | 300 |
| 470 | Coat Of Plates | 750 | 1 | 750 |
| 471 | Metal Jacket | 1900 | 1 | 1900 |
| 472 | Energy Battery | 300 | 8 | 300 |
| 473 | Hourglass | 250 | 3 | 250 |
| 474 | Void Battery | 700 | 3 | 400, 700 |
| 475 | Chronograph | 800 | 6 | 800 |
| 476 | Clockwork | 2400 | 2 | 1600, 2100 |
| 477 | Sprint Boots | 300 | 16 | 300 |
| 478 | Travel Boots | 650 | 7 | 350, 650 |
| 479 | Serpent Mask | 2800 | 5 | 850, 1350, 2000, 2800 |
| 485 | Reflex Block | 700 | 4 | 400, 700 |
| 486 | Frostburn | 2700 | 3 | 1350, 2700 |
| 487 | Fountain of Renewal | 2100 | 2 | 500, 700 |
| 488 | Crucible | 2000 | 1 | 1300 |
| 489 | Journey Boots | 1400 | 1 | 1100 |
| 490 | Halcyon Chargers | 1400 | 9 | 50, 800, 1100, 1400 |
| 492 | Aftershock | 2600 | 1 | 2600 |
| 497 | War Treads | 1600 | 3 | 950, 1300, 1600 |
| 498 | Atlas Pauldron | 1700 | 1 | 1700 |
| 499 | Book Of Eulogies | 300 | 6 | 300 |
| 500 | Barbed Needle | 800 | 10 | 500, 800 |
| 501 | Light Shield | 300 | 3 | 300 |
| 502 | Kinetic Shield | 750 | 3 | 750 |
| 504 | Lifespring | 800 | 3 | 500, 800 |
| 505 | Heavy Steel | 1150 | 13 | 850, 1150 |
| 507 | Breaking Point | 2700 | 2 | 1250, 2700 |
| 509 | Alternating Current | 2800 | 6 | 1750, 1800, 2800 |
| 511 | Eve Of Harvest | 2600 | 2 | 1900, 2300 |
| 512 | Heavy Prism | 1050 | 11 | 750, 1050 |
| 513 | Stormguard Banner | 600 | 5 | 600 |
| 516 | Contraption | 2100 | 1 | 1500 |
| 518 | Flaregun | 600 | 2 | 600 |
| 519 | Stormcrown | 2400 | 1 | 1000 |
| 520 | Poisoned Shiv | 2750 | 1 | 1950 |
| 522 | Spellfire | 2700 | 3 | 1000, 2100, 2700 |
| 523 | Dragon's Eye | 3000 | 2 | 2350, 3000 |
| 524 | Spellsword | 2800 | 1 | 2800 |
| 525 | Slumbering Husk | 2100 | 2 | 1050, 2100 |
| 538 | Warmail | 800 | 4 | 500, 800 |
| 539 | Seraphic Shell | 1900 | 6 | 1150, 1200, 1600 |

Heavy Prism is the intermediate branch of Alternating Current. All eight
observed Energy Battery purchases granted +1.5 energy regeneration as well
as +100 maximum energy. Dragonheart enters the table through its published
recipe and attributes. Its full value reconciles the final-item debits.

The simulator applies the equipment's supported HP, energy, regeneration,
weapon power, crystal power, armor, shield, attack speed and cooldown
modifiers. [Item activations](aral-item-activation.md) covers deployments,
on-use effects and the evidence for their triggers.

### Penetration and movement

| Template | Matched purchases | Full price | Registered modifiers in wire order |
|---:|---:|---:|---|
| 506 Piercing Spear | 2 | 900 | weapon 15, armor pierce 0.10 |
| 510 Piercing Shard | 2 | 900 | crystal 20, shield pierce 0.10 |
| 482 Bonesaw | 5 | 2900 | weapon 30, attack speed 0.30, armor pierce 0.10 twice |
| 496 Broken Myth | 2 | 2900 | crystal 50, shield pierce 0.10 then 0.35 |
| 533 Pulseweave | 2 | 2000 | HP 600, movement speed 0.08 in amplifier layer 2 |

Every split penetration increment above used flat layer 1. The named item
definition confirms the totals of 20% and 45%. The hosted damage paths use
the delivered guide formula, `raw × (100 + pierce × defense) / (100 + defense)`.
The 4.13 delivery attributes this formula to contemporary guides. Weapon
damage uses the attacker's armor pierce and crystal damage uses shield
pierce. True damage continues to bypass both defenses. The host caps
bypassed mitigation at 100%. Pulseweave's permanent speed amplifier and
its triggered speed boost have separate lifetimes.

### Passive defenses and equipment slows

The [defensive item excerpts](../crates/game/src/modes/aral/fixtures/defensive_items.tsv)
contain 27 adjacent `0428` cooldown and `043E` effect pairs. All cooldowns
use set mode. The two keys equal FNV-1a of the respective item names.

| Internal name | Pairs | Key | Cooldown | Effect | Duration |
|---|---:|---|---:|---:|---:|
| SeraphicShell (Celestial Shroud) | 18 | `1d654a0e` | 35 s | 342 | 0.5 s |
| Pulseweave | 9 | `891ec0a0` | 45 s | 352 | 3 s |

Multiple damage components can trigger new IDs in one opening tick.
Match 00 #84054–67 has three Pulseweave pairs, one before each impact.
The simulation shares the cooldown and schedules one burst. Shroud's
cooldown starts with the immunity window. A fresh scene gets the remaining
cooldown and any unexpired effect for equipment the hero still holds.

The [47 slow applications](../crates/game/src/modes/aral/fixtures/equipment_slows.tsv)
preserve their source. All 34 Frostburn effects (322) last 1.5 seconds.
Pulseweave deals burst damage before the 13 three-second effects (353).
The [impact excerpts](../crates/game/src/modes/aral/fixtures/equipment_impacts.tsv)
include a preceding word-0 crystal hit for every recipient. One is the
enemy crystal, which takes 207.5 at #84517 of match 04. The crystal
gets the effect marker without a movement change. Mobile targets use the
strongest surviving slow. A cleanse removes both equipment and ability
slows. None of the 47 applications has a matching `0445` or `0446` in
the following six seconds.

### Critical weapon items

| Template | Paired receipts | Observed debit and consumed components | Modifiers in grant order |
|---|---:|---|---|
| 517 Minion's Foot | 1 | 300 | 30 +0.10, 31 +0.05 |
| 508 Lucky Strike | 2 | 900 directly or 600 with Minion's Foot | 30 +0.20, 31 +0.05 |
| 491 Tyrant's Monocle | 2 | 2900 directly or 1350 with Six Sins and Lucky Strike | 4 +60, 30 +0.35, 31 +0.15 |

Stat 30 adds critical chance and 31 adds critical damage. The 4.13 captures supply
the item values. A hero's critical basic weapon hit deals its weapon component
times `1.5 + total critical damage bonus` before mitigation. The official guide
demonstrates the additive critical damage calculation on hero and minion basic
attacks. [Official weapon guide](https://www.vainglorygame.com/news/just-beginning-to-vainglorious-explaining-red-items/)

Each world uses a seeded SplitMix64 stream. A hero with positive critical chance
draws once when a basic weapon attack on a hero or minion completes windup.
Chance is capped at 100% for the draw, preserving surplus equipment modifiers.
A launched projectile retains its damage. Cancelled windups consume no draw.
Spells, attached damage components and hits on buildings retain their normal
damage. The host RNG distribution is a project choice. The original packet's
critical-hit flag is unverified.

### Consumables and Capacitor Plate

The seven ledgers cover all 341 paired receipts across 63 templates.
Dragonheart appears only as a recipe component.

| Template | Receipts | Inventory behavior |
|---|---:|---|
| 493 Weapon Infusion | 18 | Seven automatic activations, two delayed uses and nine grants with no recorded activation |
| 494 Crystal Infusion | 6 | Two automatic activations and four delayed uses |
| 481 Flare | 11 | Three new handles and eight additions to existing stacks |
| 495 Scout Trap | 31 | Nine new handles and 22 additions to existing stacks |
| 534 Capacitor Plate | 1 | Controller 354 and two +0.15 changes at selector/layer 36/2 and 34/0 |

### Declined order

Of 342 server-side purchase orders, one had no corresponding grant. The
receiving player saw another hero buy a Weapon Blade for 300 gold and request
a second one 100 ms after the first debit. Replaying that buyer's stat-6
ledger gives a balance of 251.25 before the second order. Six item instances
were outstanding, including a Healing Flask and a Vision Totem. The server
sent the second `0439` and a header-only `048F` consecutively at the same
timestamp. The single case cannot distinguish an inventory limit from the
insufficient balance. OpenHalcyon uses that pair when a supported, otherwise
valid ARAL purchase exceeds spendable gold or available slots. The buyer,
eligible witnesses and authorized observers see the pair. No instance,
modifier or currency change is committed.

### Stacks and consumption

The Android and Windows item definitions give Scout Trap and Flare five
units per slot. A grant with handle `ffffffff` adds one to a matching
non-full stack. The server keeps the original handle. Every observed
`044B` removes one unit. Of the 150 removals, 22 trap and four flare
removals left a positive count. This accounts for all 23 activations
that followed a previous removal of the same handle. A zero count releases
the slot. The next purchase allocates a new handle.

All nine mode-0 infusions immediately followed a grant while eight slots
were occupied. They self-target the buyer and leave those slots unchanged.
The six later mode-2 activations consume a held item. Definitions 283 and
284 last 150 seconds and use the hero's level at activation. A
[same-type renewal](aral-item-activation.md#infusion-level-updates)
keeps the first modifier source and grants only the difference in levels.

### Capacitor Plate

The server emits both equal modifiers after compact controller 354 and
reverses them on sale. The table names healing and barrier amplification.
Their equal values leave the individual selector assignment unresolved.

Lance was the sole Capacitor Plate buyer. In game 00 #5870–71 a
level-20 Reinforced Walls barrier is 1,275.0051. His 1,323.92 base health
and 450 bonus health give that value at the talent's 0.625 ratio and a
1.15 plate multiplier. The same multiplier applies to his own barrier
and the barriers granted to teammates.

The [29 ally barriers](../crates/game/src/modes/aral/fixtures/capacitor.tsv)
each show 757, the barrier amount in `041D` selector 4 and a 15-second
plate lockout (356). Nineteen also apply a three-second speed boost
(355). Each ally's lockout starts at the last successful speed grant.
Two blocked boosts at #26806 and #26809 did not extend the deadline.
Both allies received speed at #30146–51, only 13.3 seconds later. The
host applies the configured 1.5 speed bonus for three seconds. The
archive has no outgoing heals from this buyer to another actor, so it
cannot establish which heals trigger either effect.

### Mortal Wounds

The [wound excerpts](../crates/game/src/modes/aral/fixtures/mortal_wounds.tsv)
cover 55 compact applications of effect 29. Eighteen have a preceding
Spellfire burn (324) lasting three seconds. Twenty-one follow Poisoned
Shiv weapon impacts and last two seconds. The other sixteen come from a
hero ability. The eight consecutive Shiv triggers at game 04
#91477–93332 count every second weapon hit across lane minions and heroes,
including last hits.

All 28 observed recovery reductions use `041C` selector 35 layer 2 followed
by selector 33 layer 1. Both are −0.33 with source `0xffffffff`. Refreshes
declare a new instance and keep one shared reduction. Six tower and eight
crystal applications have no such stat changes. Thirteen natural expiries and
fifteen deaths restore the same two values once. At death the restoration
follows `0430` and precedes the victim's reveal. A fresh scene restores a
visible wound with its remaining time. The two identical values do not
resolve which selector affects healing and which affects barriers.

Spellfire can damage structures. Using the wound excerpts' zero-based
indices, match 07 #51114 applies 324 to crystal 2001 (template 292).
Effect 29 follows at #51115. Six word-16 crystal hits follow at roughly
half-second intervals, starting at #51272. The first five are 19.3333
each. At level 9 and 170 crystal power the item table gives
`(31 + 0.5 × 170) / 6`. The last hit is 18.9412. Reapplying the same
caster's burn keeps the next pending pulse. Match 01 #43348 refreshes
the burn 0.91 seconds after #43172 and the next pulse is at 1.03 seconds.

Two uninterrupted burns in the full match 04 recording support prorating
the last hit. Each window has 31 consecutive absolute `041D` updates of
Ardan's meter, about 0.1 seconds apart. After five full hits, multiply
one hit by `(elapsed seconds − 2.5) / 0.5`.

| Meter indices, zero-based | Elapsed seconds | Full hit | Predicted last hit | Observed last hit |
| --- | ---: | ---: | ---: | ---: |
| #74576–75352 | 2.990129 | 14.582968 | 14.295085 | 14.295170 (#75344) |
| #94343–94856 | 2.985531 | 10.605866 | 10.298951 | 10.298943 (#94850) |

The [host clock](../crates/sim/src/periodic.rs) pays six full hits for
exactly three seconds at 20 Hz. A refresh between pulse boundaries can
leave a shorter last interval. The two meter samples do not establish
the exact elapsed time for the crystal in match 07.

The [Ringo excerpts](../crates/game/src/modes/aral/fixtures/ringo_brew.tsv)
use one-based packet numbers. In match 04 #76936–39, protected turret
2005 receives 324 and 29 before protection effect 206 and its `0440`
text. The full recording shows six more rejections during the burn.
The sixth (#77602) and a Hellfire rejection (#77615) share a timestamp
and produce one text message. The [simulation tests](../crates/sim/src/ecs/progression/pipeline_tests.rs)
check these turret effects and unchanged health. The recording puts each
turret rejection before the corresponding hero pulse. The host still
visits targets in entity order, so the interleaving can differ.

## Catalog columns and equipment messages

The native `041C` selector and CFF0 stat ID have separate domains. Pulseweave's two captured grants each emitted native selector 18 in amplifier layer 2 at +0.08. The same numeric ID in CFF0 means attack range. The equipment definition instead supplies `BONUS_BASE_MSPD` as passive tuning, and the simulation applies that to movement. Changes to an operator's attack-range column cannot change Pulseweave's speed.

Piercing Spear and Piercing Shard each contributed their 0.10 penetration in two recorded grants. Bonesaw had five grants with two 0.10 armor-penetration entries and a 0.20 passive total. Broken Myth had two grants with 0.10 and 0.35 shield-penetration entries and a 0.45 passive total. The loaded complete-item tuning supplies the total. A grant emits the component portion first and the residual second, preserving the original wire order. A sale or recipe consumption reverses those same configured operands. The simulator separately accumulates armor penetration, shield penetration and movement amplification.

## Equipment effects, upgrades and reconnects

The [equipment excerpts](../crates/game/src/modes/aral/fixtures/equipment.tsv)
cover all 341 matched purchases of 63 templates. They retain the ordered
debit, component removals, grant, permanent effects, initial capacity
counts, automatic infusion activations and equipment stat changes. The
excerpts omit Idris's separate 823 range transition. The test maps
dynamically allocated effect IDs once for each actor and checks that later
cancellations address those same IDs. The [four sale excerpts](../crates/game/src/modes/aral/fixtures/equipment_sales.tsv)
include the reversal of Stormcrown's health, regeneration and cooldown
bonuses followed by cancellation of effects 333 and 335. Summing each
seller's signed `041D` changes to spendable gold from the initial 2,000
gives the pre-sale balance. The captured final `041D` sets an absolute
balance and preserves fractional earnings.

| Game and seller | Sold item | Credits | Spending | Before sale | Refund | Final balance |
|---|---|---:|---:|---:|---:|---:|
| 00 · 1502 | Hourglass | 11,311.25 | 11,650 | 1,661.25 | 125 | 1,786.25 |
| 04 · 1503 | Blazing Salvo | 11,375 | 12,100 | 1,275 | 350 | 1,625 |
| 04 · 1501 | Stormcrown | 15,895 | 14,200 | 3,695 | 1,200 | 4,895 |
| 08 · 1500 | Scout Trap | 3,210 | 3,000 | 2,210 | 25 | 2,235 |

The inventory regression supplies the preceding earnings and spending,
then compares the complete sale to the archive. A simulation test covers
the half-coin and quarter-coin carry in the Hourglass receipt. Later
income cannot change a receipt already queued for another seat.

The 36 boot receipts use the following permanent effects. The initial
ARAL scene declares 273, and each purchase in the table that lists it
applies it again under the same handle. An upgrade from Travel Boots cancels 275
and 273, removes the speed of the current travel stacks and then consumes
the old item. All three stacks together contribute 0.5 speed. The
permanent boot speed has no additional flat `041C` in these receipts.

| Item | Compact effects in order |
|---|---|
| Sprint Boots | 274 |
| Travel Boots, War Treads | 275, 273 |
| Journey Boots | 276, 273 |
| Halcyon Chargers | 273, 275, 277 |

A fresh scene carries held items, their cooldowns and the equipment stat
layers in `03F3`. The host restores each shared controller once. Separate
energy regeneration and the two plate modifiers still need their own
messages. Idris gains 30 stamina capacity from 300 energy at
`ff8a37e1` #57725–27. Lance gains 75 from 250 energy at `b98d3255`
#19962–64. The following stamina pulses are 1.02 and 2.73625 respectively.
The held energy contribution occupies the bonus layer of the secondary
maximum and is removed when sold.

The [217 power stack pairs](../crates/game/src/modes/aral/fixtures/power_stacks.tsv)
all carry an absolute `0443` count followed by an additive `041C` referencing
that effect instance. Breaking Point uses 258 and 5 weapon power per stack
in 102 pairs. Dragon's Eye uses 337 and 10 crystal power per stack in
115 pairs. Decay removes up to five or three stacks together. ARAL uses
the catalog delay and a one-second cadence. The recordings show timing
variation, particularly for Dragon's Eye. A reconnect restores the count
with its power already in `03F3`. Selling the last copy releases the
remaining stack power and controllers. The archive contains no sale of
these two items during an active stack window.

Six deaths in games 00 and 04 occurred with active stacks. All six
retained the stacks past death. In game 04 at #85515 the hero died with
eight Breaking Point stacks. The following two counts were three at
+2.26 seconds and zero at +3.29 seconds.

The [Minion's Foot excerpt](../crates/game/src/modes/aral/fixtures/minions_foot.tsv)
tracks Ringo's effect 304 from purchase at #2573 in game 02 through his
attack at #5312. The original instance is cancelled at #5378, immediately
before the critical impact at #5379. The later Lucky Strike recipe consumes
the component without another cancellation. The host reserves that first
attack during windup and flight. A cancelled swing or missed projectile
releases the reservation. The single observed attack landed successfully.

### Alternating Current and Poisoned Shiv

The [773 attack records](../crates/game/src/modes/aral/fixtures/attack_items.tsv)
follow 229 permanent Alternating Current grants (297). Each of the 226
observed discharges applies 298 for half a second to the new target and
immediately cancels the attacker's exact 297 instance with `0445`.
Two other grants precede the owner's death and the last reaches the
end of the recording. A restored scene replays a live charge once.
Selling the last copy removes the charge.

The 226 recipients comprise 116 heroes, 63 lane minions, 27 towers,
13 crystals and seven Scout Cams. In 216 cases a crystal `041E` with
word 1 from that attacker to that target precedes 298 in the same
received segment. The host applies the item's crystal ratio before the
marker and the regular weapon component. In match 00 all 50 Varya
[primary beams](../crates/game/src/modes/aral/fixtures/alternating_chain.tsv)
(963) after purchase advance the counter. Ten arm 297 and 40 spend it.
One grant (#90804) and three discharges (#94717, #96118 and #98578)
follow deaths at #90781, #94683, #96065 and #98495 respectively.
The attacker advances the counter without damaging the fallen target.
The [basic attacks](../crates/game/src/modes/aral/fixtures/alternating_basics.tsv)
also keep each charge transition between 961 and 63. The beam and
reveals remain restricted to witnesses.
Cameras take exactly one health per hit,
including all six camera hits that arm 297 and seven that discharge it.

All 21 Poisoned Shiv grants (310) bind to the attacker. The next hit
applies Mortal Wounds (29) before cancellation of 310. Thirteen
cancellations immediately follow 29. Eight follow the two recovery
changes. Reapplying a wound retains the existing recovery penalty.

### Aftershock

Match 08 contains [nine grants of 272](../crates/game/src/modes/aral/fixtures/aftershock.tsv)
on Blackfeather. The effect has duration bits `bc00` and can trigger
from a basic attack embedded in the casting ability (#34007–39).
Eight charges discharge during the recording. The ninth remains armed
at the end. The archive establishes no timeout for a pending charge.

An opposing witness receives two `0428` sets of one second for
`704bbe25` (Aftershock) per discharge. The first precedes the weapon
hit. The second immediately follows the target's 0.1-second marker
299 and the cancellation of the attacker's 272. Between the two sets
the bonus crystal impact uses word 1. At #33527–29 and #34032–34,
118.477 damage restores 29.619 HP to the attacker, exactly one quarter
of the damage before rounding. The two hits on crystal 2001 at #41593
and #42177 each deal the non-hero cap of 300. The host uses the
quarter-rate heal in ARAL and retains the standard mode's own rule.

### Stormguard Banner and Stormcrown

In game 04, hero 1501 held Stormguard Banner from #1975 to #61991.
During that window the hero dealt 176 weapon hits with word 5 and
22 with word 15. None had a Stormguard cooldown, hit marker or bonus
true damage. The Banner has no non-jungle multiplier in the item
table. The host keeps its jungle proc and skips lane targets in ARAL.

The same hero bought Stormcrown at #61995. All [ten discharges](../crates/game/src/modes/aral/fixtures/stormcrown.tsv)
begin with `0428` setting `db161949` to six seconds. The next weapon
component precedes a true-damage `041E` with word 1, type 2 and
operand bits `c33b7fcf`. At level 12 the damage is
`(500 + 11 × 22.727) × 0.25` for heroes, lane minions, towers and the
crystal. The 0.1-second 334 marker follows that component. On all
seven hero and minion targets, Serpent Mask heals 28.12489 before
334. Lifesteal from the original weapon component follows 334.

### Clockwork

The [Gwen activation](../crates/game/src/modes/aral/fixtures/clockwork.tsv)
in game 08 starts with a three-second set for `cee0d798` at #38254.
At #38258–63 six adjustments carry negative zero (`80000000`) in
opening order for taunt, dance, withdraw, C, B and A. A 0.1-second
self marker (339) precedes Gwen's weapon and crystal components.
The second component shares the lockout and emits no additional
activation.

The host derives the six keys from each declared ARAL cooldown
profile. It excludes internal recast keys and the shared attack
timer. The three ability adjustments use the simulated reduction
of 10% of the remaining cooldown with a cap of three seconds.
Only zero adjustments are observed for this item. On first sight
during the lockout a recipient gets its remaining duration without
reapplying the cuts or replaying the marker.
