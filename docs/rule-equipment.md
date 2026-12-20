# Verifying equipment and recovery

Start with the actor, the item or effect instance, and the moment the
component lands. A single basic attack can generate several damage and
healing records. A green number can appear at full health. Comparing
only final HP misses both cases.

The ARAL references below use zero-based packet numbers in original
games 00, 01, 02, 04, 06, 07 and 08. Each game records one receiver.
Tests that reconstruct a fight in a fresh room isolate the stated
conditions. Reconnects and other players' views are local checks unless
an original trace covers that view.

## Identify the modifier

Read the actor, source, value, index, layer and set mode of each
`041C`. For an effect source, join the source to a previous `043E`
or `043F` instance on that target. The source may name the original
instance even after another stack or refresh. For source `ffffffff`,
look at equipment receipts and mode-wide changes.

| Original evidence | Interpretation | Check |
| --- | --- | --- |
| 01 #2197–98 and #36535–38 | Amael buys Kinetic Shield and upgrades to Seraphic Shell. Shield index 8, layer 1, source `ffffffff` changes by +55, −55 and +95. | Replay the [equipment transactions](../crates/game/src/modes/aral/fixtures/equipment.tsv) in order, including consumption of the component. |
| 02 #25781–94 | Lance activates level-seven Weapon Infusion. Both defenses use layer 1 with source 8578 from effect 283. Each receives 5.4545455, 9.090909 and 0.90909094. | Compare the entire [declaration, level and twelve deltas](../crates/game/src/modes/aral/fixtures/infusion_defenses.tsv). Only remap the allocated instance. |
| 00 #88167–90153 | Alpha's Bonesaw applies three effects 265 to Varya. Armor index 7, layer 2 changes by −0.1 three times, then +0.1 three times. | All six [attribute changes](../crates/game/src/modes/aral/bonesaw.rs) reference the first instance 15013. |
| Solo Rise `c65272bb` #3912–16 | Five allied heroes receive +0.1 on weapon index 4, layer 2, source `ffffffff`, about 1.25 s after match start. | The [assistance rule](game-wire.md) runs for explicit Very Easy. The lobby selection is absent from the original. The difficulty mapping is inferred. |

The [hero comparison](../scripts/protocol_parity_heroes.py) reports
`source=buff:283` for Lance's shield deltas and `source=none` for
Amael's purchases. It resolves an instance only while the same target
holds it. If a declared actor shares the number, the report keeps both
interpretations as ambiguous. In 04 #72859, `0445` removes instance
8477. The eight reversals at #72860–67 still reference 8477 and remain
`source=unknown` in the report.

The same Solo recording is paired with both Very Easy and Medium in
the [protocol comparison](seeded-gameplay-qa.md#run-the-full-protocol-comparison).
Medium's equipment grants use layer 1. An absent layer 2 there cannot
establish an incorrect equipment encoding. Likewise, compare Varya
under Bonesaw with another shred application and Lance under infusion
with another infusion. A different build can leave two observed sets
of encodings disjoint for a given hero.

## Follow one hit

1. Choose the attack form at release. The [shared classifier](../crates/sim/src/ecs/world.rs)
   uses current attack range and keeps both Lance templates melee.
   Varya's beam is ranged. Book of Eulogies, Shiversteel, Dragonblood
   Contract and Breaking Point use that classification. The
   [profile check](../crates/sim/src/items/effects_tests.rs) covers the
   base hero catalog. ARAL 02 #4442 independently shows Lance receiving
   the melee last-hit amount of 30.
2. Preserve the committed shot and resolve each component once.
   [Twirling Silver](aral-ability-overrides.md#twirling-silver-and-bullet-split)
   places the bonus crystal hit before the weapon. A lethal bonus can
   still leave a visible weapon impact. The two parts share opening
   target HP and produce at most one defeat. Critical damage applies
   to the weapon component.
3. Select the quantity required by the rule from the immutable
   [damage receipt](../crates/sim/src/ecs/progression/damage.rs).
   `hp_loss` measures actual health lost. `damage_before_hp_cap()`
   includes absorbed damage and overkill. `vampirism_base()` caps
   that amount at opening target HP. A fully absorbed hit can still
   pay Vampirism. The [equipment handlers](../crates/sim/src/items/hits.rs)
   keep the recipient and attacker reactions in a fixed order.
4. Publish the displayed heal and account for effective healing
   separately. The [Book and Vampirism excerpts](../crates/game/src/modes/aral/fixtures/vamp_cap.tsv)
   put the flat last-hit heal before the lethal hit with the wearer's
   ID as source. The percentage heal follows with source `ffffffff`.
   `ItemEvent::EquipmentHeal` carries the adjusted displayed amount.
   Only an increase in HP triggers `CombatEvent::Heal`, healing credit
   and further on-heal effects.

### Core Charge and Core Overclock

The [charge excerpt](../crates/game/src/modes/aral/fixtures/alpha_charge.tsv)
and the [Termination excerpt](../crates/game/src/modes/aral/fixtures/alpha_termination.tsv)
contain 76 Core Charge plays from ARAL 00. Thirty-one stop a walk with
`03FB` before `0415`. All 76 show a position correction, reveal 61 and
thruster 693. The 51 hero and three tower targets also show 66. The 22
minion targets omit it. A health debit precedes 693 in 75 plays. Alpha
already has one HP at #88362.

Fifty-eight plays send a speed-16 dash and the launch position after
693. The other 18 keep the thruster while standing still, including
both casts 4 m from tower 2015. For the 33 dashes with a matching prior
target fix, the offset towards Alpha is 1.6 m for heroes and 1.9 m for
minions along the three-dimensional direction. The timer uses planar
distance. All 33 match `max(0.1, (distance - 2.6) / 16)` truncated to
binary16. Rounding to nearest adds one unit in the last place at
#40898 and #62313. Fifty-six of the 76 timers use the 0.1 s minimum.
Estimating target range from the dash length and projected offset
reproduces 56 of the 58 moving timers, including cases with a stale
position fix. The two exceptions are #82214 and #83830.
The model uses a 2.6 m tower offset. At #83836 the
recorded endpoint lies 2.5663 m from tower 2014. Fourteen of 18 standing
grants arrive 90–115 ms after the play. The model applies a 100 ms
minimum to the flight time. For moving casts the observed interval
ranges from 0 to 584 ms. The exact landing tick and the positions of
moving targets such as #82214 remain estimates.

Five plays lack a grant of 689. All five show a 0.5 s self-application
of 19 near Lyra's Bright Bulwark slow 710. Idris shows the same pair
at #99804 and #99810. None of the eight applications of 19 in the
seven recordings has an immediate `03FB`. The [room checks](../crates/game/src/abilities/aral_input_tests/fields/alpha/charge.rs)
cover the launch on both connections and a Bulwark interruption before
landing. The other two applications of 19 follow [Lance's knockback](../crates/game/src/modes/aral/fixtures/lance_wall.tsv).
Alpha still gains 689 at #23969 between 19 and the stun at #23976.

The [overload excerpt](../crates/game/src/modes/aral/fixtures/alpha_overload.tsv)
starts with Alpha's level-20 talent 698. The same actor buys Heavy
Steel and Barbed Needle for 55 flat weapon power. At #8418–27, Barbed
Needle heals 30 before a lethal weapon hit. That hit and the following
crystal hit each pay 1.6992158. An adjacent minion takes 25 crystal
damage, half the primary amount. Both main components share the
victim's starting HP through the [committed strike](../crates/sim/src/ecs/progression/strike.rs).

On a repeat hit, resolve the old stacks before granting the new ones.
At #8999–9008 the weapon hit precedes Alpha's own heal, both `0441`
timer renewals, weapon lifesteal, the crystal hit and crystal lifesteal.
The new pair of effects follows. At rank three, the heal for one stack
against a minion is `(9 + 55 × 0.03) × 0.25 = 2.6625`.
The [fixture checks](../crates/game/src/abilities/aral_input_tests/fields/alpha/overload.rs)
reconstruct 186 heals from ability ranks, prior attack speed grants and
flat weapon power at contact. They cover 114 hero hits, ten tower hits
and 62 minion hits. Eighteen contacts grant new Breaking Point stacks
before the heal appears. Their weapon power affects the next hit.
Three more renewals show a cooldown and heal without a matching
damage record on the same tick. Their target types remain unknown.

Each of the 71 landed charges declares both 689 and 690. Only 32 grant
`+0.15` at attack speed index 15, layer 1, source `ffffffff`.
The other 39 refresh a four-stack grant. The first instance of each
effect owns its timer. Prime Directive can clear the cost increase
independently. Four natural expirations, three deaths and three
reboots reverse all 32 increments. On reboot, `042F` and 683 precede
the cancellation of 689, the inverse speed delta and the cancellation
of 690. An ordinary death emits only the inverse delta after `0430`.

The [recovery excerpt](../crates/game/src/modes/aral/fixtures/alpha_recovery.tsv)
contains 68 shared attack timers after 71 Core Charge grants. Each
sets `0.35 / attack speed` after a delay of about 200 ms. Grants
#23969 and #56694 precede stuns. Self-destruct follows #88835.
All three lack this timer. Atlas Pauldron halves speed on layer 2
between #74645 and #75715, doubling the two timers in that interval.

All 75 A and B timers agree bit for bit when the base rate uses a
fused multiply-add for level growth, layer 1 accumulates each change
in single precision, and the final sum and division use double
precision. The rounding left by the inverse grant is visible after
reboot at #55912.

### Prime Directive

The [ARAL 00 scan excerpt](../crates/game/src/modes/aral/fixtures/alpha_directive.tsv)
contains ten casts, nine dashes and seven resolved strikes. Each scan
fires projectile 4 from `EyeLaserShot` and declares effect 692 for
`range / 30 + 0.1` seconds. The empty scan at #78640–41 expires on
the client. The other nine scans each slow one actor with 691, eight
heroes and one tower. Each 693 precedes a 200 ms dash and the original
position. Its speed uses all three components of the destination,
including elevation above zero.

For stationary heroes the endpoint is 2 m beyond the target
(#57777 and #66182). The tower at #43080 has its center at
`(17.06, 1.93)`. The dash ends at `(20.005066, -0.776766)`, 4 m
beyond that center. The recorded stops before maximum range are
0.040–0.085 m short of the modeled 1, 4, 7 and 10 m sweep endpoints.

The [strike](../crates/sim/src/heroes/kits/alpha.rs) reads the
remaining stacks when it lands. At #28050–53 a level-six Alpha with 55
flat weapon power and a 24% weapon bonus hits a lane minion for
`(0.6 × (55 + 157 × 0.24) + 4 × 0.4 × 55) / 2 = 71.804` weapon and
`(100 + 4 × 60) / 2 = 170` crystal. Each hit pays its own lifesteal.
The first term includes Core Overclock. Only flat weapon power enters
the per-stack term. At #55815–19 reboot cancels all four stacks before
the strike. The minion at #55872–75 takes 28.3512 and 60. Its opening
56 HP caps the second heal at 5.6. Tower 2015 at #43125–31 gets one
short reveal and two aggro markers. Both hits precede the cancellation
of 690 and the shared attack timer. All seven timers recover
`0.7 / attack speed` seconds.

Lyra gains 30 armor and shield from Warmail (#4524–25). Buying
Fountain of Renewal removes those bonuses and grants 40 of each
(#63298–63307). At level nine she has 101.368 armor and 85.456
shield. A one-stack strike from level-ten Alpha at #66295–98 deals
39.62735 weapon and 107.84229 crystal damage, healing Alpha for
3.962735 and 10.78423.

The [checks](../crates/game/src/abilities/aral_input_tests/fields/alpha/directive.rs)
cover all 23 weapon and crystal pairs. The scan width and the exact
ordering of moving victims remain estimates. Three dashes start in the
same network update as the target play, six in the next one. The model
uses the 100 ms animation delay. A stun follows #57767 and the last
dash is near the end of the recording. Neither has a recorded strike.

### Capacity and barriers

Use the highest eligible equipment rate once. Serpent Mask spends
additional capacity on weapon hits against heroes, Eve of Harvest on
crystal hits against heroes. Each meter samples its balance and the
wearer's missing HP on the first eligible contact of a tick. Limit
the extra 25% heal by both. Each `0443` reports an absolute balance
after subtracting the whole part of the eligible damage. The last
write in the tick survives. ARAL 00 #76627–34 demonstrates two
successive payouts from the same balance and deficit.

An ability denied by Celestial Shroud or spawn protection still
reports the current balance of the matching meter. The
[blocked contacts](../crates/game/src/modes/aral/fixtures/blocked_vamp.tsv)
include seven Eve updates in 00 and two Serpent updates in 04.
In 00 #83061–73 the first spear hit leaves 348. The second hero's
Shroud blocks the spell, then 0443 repeats 348. At #84987–91 the
hero on the platform repeats 286 after a storm strike on another
hero. A blocked component neither spends the meter nor restores
its opening value. It grants no heal. A barrier that absorbs a
landed hit uses the separate rule below.

In 00 #82101–04 a blocked stun, Eve's 0443, Idris's 826 and true
sight 63 arrive in that order. On damaging hits the same 0443
precedes 826, then the heal. The [room tests](../crates/game/src/abilities/aral_input_tests/fields/varya/vamp.rs)
check both recipients. A periodic recharge carries no impact target
and cannot move ahead of another hit's feedback.

The [barrier excerpts](../crates/game/src/modes/aral/fixtures/vamp_barriers.tsv)
contain 13 heals in four games. With Alpha at 1 HP behind a barrier,
Varya's 56.85355 crystal hit at 00 #88336 spends the remaining six
points of Eve. She sees `1 × 0.15 + 6 × 0.25 = 1.65`. The next two
hits each display 0.15. Glaive's Bloodsong samples the previous stack
count and shares the equipment rate. The available unshielded overkills
also exhaust capacity or the wearer's deficit, leaving the pool's
overkill behavior unresolved. See [item activation](aral-item-activation.md#barriers-and-vampirism)
for the numbers and [Warmail](aral-item-activation.md#warmail) for
128 enemy hero hits across four purchases with no observed retaliation.

## Reconstruct the shield and blast

For ARAL heroes, start with the level-one shield and evaluate
`growth.mul_add(level - 1, base)` in single precision. Add the
equipment and active infusion layer. Infusions retain the consumed
level until refreshed. The ordered `041C` additions for Rona in 04
#91692, #91696 and #91700 give 19.999998. Rounding that to 20 changes
Vanguard #93526 by one unit in the last place. The
[Vanguard replay](../crates/game/src/abilities/aral_input_tests/fields/ardan_vanguard.rs)
checks the complete impact body for 20 hero and 12 minion contacts,
including four hits against infused heroes.

For an unpierced crystal skill against an ARAL hero, evaluate
`raw × 100 / (100 + shield)` in double precision, then round to the
wire float. An exploratory check across the seven games kept
hero-to-hero `041E` records with word 10, type 1 and damage above 35,
excluding prior shield changes on the victim and shield pierce changes
on the attacker. Starting at level four, follow `0434`, invert the
formula and round the inferred raw amount to the nearest integer.
Keep a candidate only when its forward result differs from recorded
damage by at most 0.0002. Six games yielded 82 candidates. Incremental
shield growth and single-precision division matched 54 exactly.
The calculation above matched all 82. This screen infers raw damage
from the same observations. The independent checks use known ranks,
level changes and equipment.

The [Alpha excerpt](../crates/game/src/modes/aral/fixtures/alpha_termination.tsv)
contains two points in Termination Protocol, a Serpent Mask purchase
and seven level gains for Varya. At #88997 the rank-two blast deals
933 raw against 51.82 shield. The impact and 15% heal have float bits
`c419a2c9` and `42b85cf2`. The earlier barrier break at #88852 starts
the explosion. The enemy triggers reboot at #88965, before the impact.
The heal remains visible. The primary HP assignment of −10000 at
#89005 leaves the reboot active. The simulation keeps this heal out
of the reboot pool. The recording does not show a separate pool delta
at that instant. The only observed cast breaks early. The three-second
charge, 1.5-second speed transition and half-second startup use the
content timings. The first observed slow at #88583 is 1.361 seconds
after the play. During the charge #88532 and #88822 still renew the
overload timers, but only the equipment heal appears.

## Item Travel in ARAL

Every hero starts with three steps on permanent controller 273.
The [simulation](../crates/sim/src/maps/travel.rs) removes the current
bonus on an enemy hero or tower contact. The first step returns on the
map's half-second phase after five seconds free of those hits. Each
following second adds another 1/6 on attribute 18, layer 1. Receive
timestamps support the cadence but cannot resolve the exact tick at
the recovery threshold.

Across seven games, applying all 1,418 recorded Travel deltas in order
kept each hero between zero and three steps. Grouping negative 041E
records by victim and receive time, 287 hero-only groups and 71
tower-only groups hit heroes with Travel remaining. All cleared it.
All 322 minion-only groups left the bonus intact. The
[Gwen replay](../crates/game/src/modes/aral/fixtures/gwen.tsv) shows
the distinction at 08 #10932–33 and #23331–32. Skedaddle has its own
[controller and cadence](gwen-skedaddle.md#learning-and-travel-in-aral).

In 01 [#3586–90](../crates/game/src/modes/aral/fixtures/reim_frost.tsv)
the debit precedes Reim's fortified health and mutual sight. The spear
at 00 #35921–24 shows flash 966, the debit, 0428 and shield 342,
with no matching HP loss. A missing damage packet alone does not
identify a shield. Upgrading Travel Boots also clears the steps.
There are 219 increments between death and respawn across 72 deaths.
In 04 the hero dies at #75391, recovers all three steps, spends them
on the upgrade at #82228 and recovers all three again before #83001.

## Run the checks

Run from the repository root with Cargo Nextest. The simulation cases
exercise the health ledger and timers. The game cases compare emitted
records, including the original declaration and instance references.

```sh
cargo nextest run --locked -p halcyon-sim --lib -E 'test(/items::vamp|aral_vamp|aral_book|aral_shield|attack_form|twirling|termination_protocol|warmail|infusion/)'
cargo nextest run --locked -p halcyon-game --lib -E 'test(/fields::alpha|fields::ardan_vanguard|fields::ringo|bonesaw|infusion|archived_inventory|vamp|very_easy_solo_rise_adds/)'
```
