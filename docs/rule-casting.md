# Casting rules and evidence

Start with [Adding game rules](game-rules.md). A player request, an assisted
tap and a bot order can all produce the same simulation command. A client
button, a simulation slot and the action that plays on screen can have
different identities.

## Where to add a cast

| Decision | Owner | What the rule supplies |
| --- | --- | --- |
| Button, accepted input, override and cancellation | [Catalog](../crates/game/src/abilities/catalog.rs) and [recast buttons](../crates/game/src/abilities/catalog/recasts.rs) | Translate the current selector into one slot and target. Preserve the play selector and original height for projection. |
| Visibility and assisted selection | [CastTargets](../crates/game/src/abilities/catalog/targets.rs) | For an ARAL seat, check declaration and team visibility before using another actor as a target or aim point. Filter actor kind before ranking candidates. |
| Aim, cost, timing and release | [CastPolicy](../crates/sim/src/combat/casting.rs) and [AimPolicy](../crates/sim/src/combat/casting/aim.rs) | Resolve the route for this room, choose when to debit and when the cooldown starts, then check the active action. |
| Rank, form, required marks, cost and charges | [Kit admission](../crates/sim/src/heroes/engine/context/admission.rs) and [commit](../crates/sim/src/heroes/engine/context/commit.rs) | Describe the action in the hero kit. Keep the conditions that can reject it available to a read-only preview. |
| Flight and contact | [TargetedStrike](../crates/sim/src/heroes/kits/targeted_strike.rs) and the owning kit | Retain identity across ticks. Choose when to sample stats, whether to approach a fixed point, and which attack effects fire at contact. |
| Impact and persistent presentation | [ImpactStyle](../crates/game/src/replication/impact.rs) and [hero wire state](../crates/game/src/abilities/hero_wire/mod.rs) | Select the impact word, school and sight cue independently. Store any live buff instance and its original attribute change for reconnection and removal. |

Use `Room::project_cast_point` for the accepted location and
`Room::preview_cast` to check an order without spending a resource, breaking
recall or arming an item. Keep an explicit choice of actor separate from a
point near that actor. For example, Ozo C requires a hero. A closer enemy
minion should never hide an eligible hero from a tap or a bot.

At release, validate the caster, target, action, stage and any required mark
again. A recast that expires during startup cannot become a fresh paid cast.
Anka and Inara require marks owned by the caster. Churnwalker requires a live
owned chain. A tracked actor can move out of starting range during Ringo C.
Death and loss of target eligibility still stop that release.

A kit callback sees the reserved resources and charges. Return an error
before applying damage, movement or another irreversible effect. The
reservation can restore the release debit, charge state, cooldown and event
suffix. It cannot undo arbitrary world changes or a prior startup payment.

## Clocks and cancellation

Keep authored seconds through modifiers. [CooldownClock](../crates/sim/src/combat/casting/cooldown.rs)
converts the final duration to ticks. A fresh timer can carry its original
seconds on `0428`. A snapshot or adjusted timer needs the actual time left.
Choose the clock owner separately from the cost owner.

| Start of cooldown | Example | Consequence |
| --- | --- | --- |
| Start | Adagio's Verse on the legacy route | The upfront debit and timer survive an interruption. |
| Release | Ringo A, B and C in ARAL | A prepaid start publishes energy once. An invalid release cannot arm a new cooldown. |
| Charge end | Amael A and Ylva A | Hold the timer until the charge releases or closes. |
| Recast end | Varya B and Inara C | Keep the paid duration while the window is open. Move the deadline when the last stage ends, retaining prior adjustments. |
| Controller end | Lyra A, Skye A and Idris C | The controller settles its own timer when it finishes. |

[Cancel handling](../crates/sim/src/combat/casting/cancel.rs) separates an
unreleased windup from a running controller. A same-tick retry must survive
a cancellation of its predecessor. A pending start with an unpublished
debit still owes one payment. Older recorded starts omit the optional debit.

The 48 archived `0414` requests occur in groups before target selection.
They provide no example of a single-button confirmation. Tests for an
individual `0414` and `043C` reply exercise the host's compatibility logic.
See [ARAL overrides](aral-ability-overrides.md) for the separate stun and
controller sequences.

## Recorded point and stage coverage

- [Point requests](../crates/game/src/modes/aral/fixtures/cast_points.tsv)
  pair 91 original `0412` inputs with 91 different `0416` locations across
  15 slots on 10 heroes. The test reconstructs ranks from 50 grants and
  origins from 68 stops and 23 position corrections. It checks the three
  coordinates within 0.001 units and requires one play per accepted input.
  A projected aim can have a different length from the subsequent dash.
- [Recast requests](../crates/game/src/modes/aral/fixtures/recast_points.tsv)
  contain 37 presses across 61 requests, including repeated inputs. The
  21 Varya, 15 Amael and one Inara press produce 51 point plays. Varya's
  charged sequence accepts move buttons 5 and 6. The extra play on 7
  cannot advance the sequence. The fixture includes 21 moves and 30 timers.
- [Registration checks](../crates/sim/src/combat/casting/tests/registration.rs)
  check reachable actions and policy ownership in the kit catalog.
  [Recast admission tests](../crates/game/src/abilities/hero_wire/tests/recast_admission.rs)
  reject all 18 registered non-cancel overrides before their windows open.
  These are synthetic coverage checks. Independent recordings cover only
  the actions and conditions represented by their fixtures.

## Worked example, Rona's Foesplitter

ARAL 04 shows Rona as actor 1501 from another seat. The
[plays](../crates/game/src/modes/aral/fixtures/rona_second_hit.tsv) are
original `0415` messages. The tests reconstruct matching `0411` requests
and remap actor IDs for the controlled seat. Four of 16 follow-ups change
victim. Button 1 opens the strike and button 4 selects the follow-up.
The separate basic attack overrides on 10, 11 and 12 play button 3.

Of 34 opening plays, 19 show a `0403` dash. Each speed agrees with a
0.29 s journey including height. Twelve endpoints have an independent
recipient position or map coordinate. Seven moving targets lack a precise
fix at release. The other completed strikes have a separate contact frame
without a dash. The host models this delay as 0.1 s. In #85424–85515 the
caster dies in transit and earns no resource, override or recovery.

The [damage observations](../crates/sim/src/heroes/kits/targeted_strike/foesplitter.tsv)
retain the signed `041E` operands for 32 opening and 16 follow-up pairs.
The remaining completed opener at #98882 has a sight pair and window grant
without a recorded health delta. The samples use level and rank grants,
flat and percentage attribute changes, and the clamped resource stream.
For #93871, Ardan's 100.01 base armor plus 60 bonus armor has one prior
10% shred and Rona has 20% pierce. The new stack at #93878 belongs to the
next hit.

1. Sample both damage components before the weapon can trigger equipment.
   The opener uses 0.9 times total weapon power and a crystal term of
   10, 20, 30, 40 or 70 plus crystal power. The two impact words are 15
   and 3. The crystal power coefficient comes from the ability data.
   These recordings have no independent crystal power variation.
2. The follow-up uses the primary ability's maximum damage formula. Scale
   each component by `(1 + 0.01 * bloodrage) / 2` and round separately
   before armor and shield mitigation. In #9426–9486 bloodrage rises
   from 69.7436 to 72.0294 between the play and the weapon contact.
   The attack's own reward comes later.
3. The weapon uses the ordinary attack path and word 5. Its resource
   gain and one-second B reduction precede the crystal hit with word 10.
   An item can add a contact between them, as Stormcrown does in #83712.
   The [level-nine sequence](../crates/game/src/modes/aral/fixtures/rona_contacts.tsv)
   has exactly 25 bloodrage. The raw crystal term rounds from 87.5 to 88.
   The reciprocal sight pair precedes the opening weapon and the follow-up
   crystal hit. Minions have no pair and structures only get the target cue.
4. Apply Mortal Wound, consume the window, clear bloodrage and grant
   attack speed. The [recovery fixture](../crates/game/src/modes/aral/fixtures/rona_recovery.tsv)
   contains 33 opener recoveries and 16 follow-up recoveries. The timer
   uses 0.5 s divided by attack speed before the new boost. The boost lasts
   four seconds. The original instance reverses the same amount even if
   the rank changes.

In the same recording, 251 ordinary attacks and 16 follow-ups have a B
timer adjustment. The 62 replacement attacks during the window earn rage
without that adjustment. All 30 gains of 16 occur against a hero with an
active wound. Rona applied 20 of those wounds and her teammate applied
10. Wounded structures still grant 8.

In 15 Ardan and 30 Rona tower hits with a B adjustment, the tower always
answers the weapon hit with effect 197 first. Use
[`ImpactSpan::target_feedback`](../crates/sim/src/ecs/progression/span.rs)
for that reply. The kit's immediate reward follows it and precedes item
effects such as Bonesaw (#90532–36). In #78446–52 and #82688–94 the
follow-up's crystal component prompts its own tower reply. It grants no
second attack reward. The [repeat-hit test](../crates/sim/src/maps/aral/turrets.rs)
checks both attackers against the same tower in one event buffer.

## Committed strikes and last hits

The damage fixture gives each target enough health to receive both
components. The separate [lethal fixture](../crates/sim/src/heroes/kits/targeted_strike/lethal.tsv)
retains 24 damage records against three minions and the three related
vampirism displays. Use the wave and the minion's position within it to
reconstruct max HP. Subtract the earlier `041E` values before resolving
the strike.

| Victim and birth | Starting HP | HP before strike | Component taking the last HP | Death |
| --- | ---: | ---: | --- | --- |
| Lead minion 3591, #2425 | 794 | 11.54 | Weapon #5361 | #5381 |
| Ranged minion 8544, #49275 | 406 | 271.90 | Crystal #54657 | #54673 |
| Ranged minion 9997, #63039 | 462 | 410.125 | Stormcrown #69948 | #69972 |

The [lead minion replay](../crates/game/src/abilities/aral_input_tests/fields/rona/second_hit/contacts.rs)
checks #5361–72 as one sequence. After the two hits, Mortal Wound changes
two stats. Rona loses her second-hit window, clears bloodrage, gains the
four-second attack speed grant and sets the shared attack timer. Both
stat reversals follow the single death at #5381. Project each grant in
[the contact plan](../crates/game/src/abilities/hero_wire/buff_stats.rs)
at its own event. Only the immediately preceding recovery sample with
the same actor and grant supplies its timer.

At #69947–53 the weapon leaves 161.545 HP. Stormcrown deals 187.499
and grants 28.125 healing. The weapon grants 37.287, then the crystal
component deals 70 and grants 10.5. All three use the same opening HP
cap. The crystal reports its full operand and removes zero additional HP.

[StrikeDamage](../crates/sim/src/heroes/kits/strike_damage.rs) samples
the full formula and then isolates the term containing the base.
Choose `Base::Weapon` for Gwen and `Base::Crystal` for Rona or Ardan.
Use `Weapon::Ability` for a spell and `Weapon::Empowered` to trigger
weapon item effects. The rounded replacement attack has its own entry
point because the primary hit also grants ordinary attack rewards.

Use [`committed_strike`](../crates/sim/src/heroes/engine/context.rs)
when the weapon and its crystal bonus are already committed to one
actor. Supply the specific closing effect and include the immediate kit
changes that precede death. [The strike scope](../crates/sim/src/ecs/progression/strike.rs)
holds the first lethal receipt until the callback ends. It settles one death,
one last hit and one reward. A nested attack gets a distinct scope, even
against the same target. This behavior applies to the three ordinary
enemy lane minion templates in ARAL. Protected structures, summons and
heroes retain their own contact rules.

Glaive's Twisted Stroke, Alpha's Core Charge and Rona's Foesplitter use
this path. All three recorded Blood for Blood hits against minions leave
health after the weapon (#31023, #45497 and #86710). There is no sample
of an earlier lethal component for that ability. Talent variants, other
modes and unobserved rank combinations need independent samples before
extending these ARAL conclusions.

## Varya's strike markers and Travel

The [ARAL 00 and 07 room tests](../crates/game/src/abilities/aral_input_tests/fields/varya.rs)
check each marked victim independently. In all 23 adjacent pairs of a
negative Travel change and a Varya marker, the marker comes first.
These include nine storm hits (987), eight spear impacts (966),
one spear hop (967), two basic hits (961), two chain hops (964) and
one Arc Recursion beam (976). At #52819–23 in game 07 the order is beam,
Travel, reciprocal 62s, then 041E. The energy and barrier gains come
after the hit. A beam projected later in the tick uses the first
[adjacent debit](../crates/game/src/abilities/hero_wire/contacts/travel.rs)
delivered to that viewer for that same victim. A [253 cancellation](aral-respawn.md#platform-protection-and-speed)
on this hit stays between sight and damage. A recovery, a different
victim or an unrelated event ends the group.

The [storm records](../crates/game/src/modes/aral/fixtures/varya_storm_sight.tsv)
show why visibility and damage need separate checks.

* Fourteen storm markers in games 00 and 07 arrive within 1.5 seconds
  of the victim's platform grant 121. None has a 62 or a health hit.
  In 07 #41659–42213 both heroes on the pad keep all three flashes.
  The first flash can still consume Travel.
* In #65446–49 a shroud absorbs the first strike. The defender sees
  987, a loss of 0.5 Travel, 0428 and 342. There is no 62 or 041E.
  The defender's team still sees the target's opposing visibility row
  change to 03 at #65478.
* At #65451–53 another defender takes damage from Varya. The caster
  remains hidden from that team from #65180 to #66146. Four hero hits
  in this interval have no 62. All eleven other storm hits with hero
  damage in games 00 and 07 have both 62s and a visible caster.
  The host requires both actors in sight for the pair. The hit marker
  alone needs the declared caster and a known victim. There is no
  simultaneous capture of Varya's view to verify the caster-side pair.
* At #66420 and #86399 the last marked hero returns to hidden 2.07 and
  2.19 seconds after the final 989. The host uses the two-second
  marker duration for the victim's visibility even on absorption.
  A [controlled overlap](../crates/game/src/abilities/aral_input_tests/fields/varya/storm.rs)
  brings two warnings together. Each victim gets one flash and one
  sight pair per wave, with a second half-strength hit. The captures
  do not independently establish the overlap multiplier.

## Buckshot and Aces High

The [ARAL 08 fixture](../crates/game/src/modes/aral/fixtures/gwen.tsv)
contains 25 Buckshot plays and two Aces High plays by Gwen (1503).
The [room replays](../crates/game/src/abilities/aral_input_tests/fields/gwen.rs)
reuse the original input and cast anchor. They place victims along the
aim ray where the recording lacks contemporaneous position corrections.
They exercise the damage and message order, leaving the exact cone angle
and edge collisions unmeasured.

The rank-one Speed Loader grant at #3711 halves Buckshot's cost and
multiplies its damage by 0.9. The card still costs 100 and does full
damage. Both abilities pay once, at play. A movement stop precedes 11
cone plays. The observed play-to-hit interval for the cone is 0.200 to
0.301 seconds. The two card launches follow play by 0.500 and 0.414
seconds. The simulation uses its normal 20 Hz clock and releases the
card one 100 ms frame before the end of the authored animation.

1. [Sample both components](../crates/sim/src/heroes/kits/gwen.rs)
   before contact. The base and bonus weapon power use weapon word 74.
   Crystal power uses crystal word 66. The recording varies crystal
   power from 75 to 190. Bonus weapon scaling comes from the ability
   data and has no independent variation in this match.
2. Buckshot hits 26 minions at half damage, 10 heroes, 10 towers and
   three crystals. Each tower answers both components with 197. Finish
   every damage pair before applying 810 to all victims, then 67 and
   69 to each hero. The two groups #20418–21 and #20763–65 show fresh
   slow instances less than two seconds apart.
3. [Use a committed sweep](../crates/sim/src/heroes/engine/context.rs)
   for effects that finish across multiple victims before awarding last
   hits. Minion 6424 starts at 406 HP and has 31.9 left after #19129.
   The first 67.5 at #19298 takes the last HP. The second 67.5, Skye's
   two hits and the control grants all precede its death at #19340.
   Other attackers also hit Skye before #19351. This sample does not
   establish the same lethal rule for heroes.
4. Both cards use projectile 28 and the muzzle name `C`. The first
   stops on Idris after a 0.9 s stun (#21338, #21360). The second
   damages the crystal (#42330–31) with no recorded stop. The
   [projectile policy](../crates/game/src/abilities/hero_wire/projectile.rs)
   uses the original aim for facing and the planar ray for travel.
   A single observed stop constrains height and approximate horizontal
   position. It cannot establish a separate muzzle offset.

The first card's stun is followed by 042E, then 20 contiguous 043C
cancellations and 0410 (#21339–60). The [contact projection](../crates/game/src/abilities/hero_wire/contacts/stop.rs)
keeps the stop at the end of the same tracked projectile. A connection
replaced during flight cannot inherit it.

Across seven ARAL captures, 40 receive batches contain a full 15 gold and
1.8 XP payment, a stop and damage from that projectile's source. All 40
place payment before contact. Receive time alone cannot establish a
simulation tick. The [ordering tests](../crates/game/src/abilities/hero_wire/contacts/income/tests.rs)
put the payment, Idris's natural stamina and the hit in the same tick.
They preserve on-hit gains. If damage creates the room for a heal, the
heal stays after the hit and its stop, so none of the heal is lost at the cap.
The [controlled damage tests](../crates/sim/src/heroes/kits/gwen/tests.rs)
also change weapon and crystal power during flight and grant control
immunity after launch. Damage uses release stats and the stun uses impact
immunity. ARAL 08 does not independently vary those conditions.
