# Native ability requests, grants and releases

## Native learning

In 24 captured 0x0436 requests, the first nearby 0x043A from the same
actor followed after 22–124 ms, with a median of 82 ms. The table gives
the grant operand and the number of observations for each request index.

| Hero template | Index 0 (A) | Index 1 (B) | Index 2 (C) |
| --- | --- | --- | --- |
| 254 Hero009 | 0 (3) | 1 (2) | No sample |
| 439 Yates | 0 (2) | 2 (2) | 3 (1) |
| 273 Idris | 0 (2) | 3 (4) | 4 (1) |
| 409 Lorelai | 0 (2) | 1 (4) | 2 (1) |

A valid request on a registered native seat spends one skill point and
increments the requested rank before the server emits the original input echo
and the 0x043A grant. Normal level and rank limits apply. The first successful
request per simulation tick is the only one that spends a point. A rejected
request consumes no point and a later eligible request can succeed.

Learning can persist a rank even where the active spell is unimplemented.
The sections below distinguish the observed grants from each tested release
and impact. Bots spend points only on abilities whose combat behavior the
simulator implements.
The recorded timing describes the captures, without a server-side delay
requirement.

## Idris A barrier lockout

ARAL 00 records 267 applications of 826 on Idris. Of those, 230
immediately follow a negative health impact. In [22 more](../crates/game/src/modes/aral/fixtures/blocked_vamp.tsv)
the order is the hit, Varya's Eve capacity, the lockout and Varya's
displayed heal. Fifteen have no health impact. Seven are Gythian Wall
openers with no crystal power. Five follow Celestial Shroud, two
follow [storm strikes on the platform](../crates/game/src/modes/aral/fixtures/varya_storm_sight.tsv)
and one follows the last Sigil pulse in the step that killed Idris
(#87868..71).

With Shroudstep learned, each of these contacts refreshes the barrier
lockout on a living Idris. The host uses the first instance of the
continuous window on reconnect. The [platform check](../crates/game/src/abilities/aral_input_tests/fields/varya/storm.rs)
also checks the unlearned case. A final pulse against a fallen actor
produces transient feedback only. The counts above describe game 00.
Game 08 includes intervening records such as #33525..37.

## Idris B

The Android catalog identifies Idris as template 273. In the played ARAL
archive for that seat, four 0x0436 requests with index 1 each received a
0x0436 echo and 0x043A grant with actor ID and operand 3. The stock room
can select Idris when its configured game data includes that name and
template. The default validation roster uses Ringo.

Four 0x0412 requests from the same seat used selector 3. Every request
contained a three-float vector and one zero padding byte. The full vector
and selector reappeared in a 0x0416 response from the same actor after
39–99 ms. The signed-zero middle component is preserved.

| Vector X, Y, Z | Nearest reported actor X, Z | Approximate planar distance |
| --- | --- | ---: |
| (-40.8939, 0, 1.4944) | (-38.417, 0.785) | 2.58 |
| (-58.2402, -0, 14.9417) | (-65.077, 12.327) | 7.32 |
| (-44.1787, -0, 3.5794) | (-46.192, 8.335) | 5.16 |
| (-34.1510, 0, -0.7185) | (-36.317, 5.817) | 6.88 |

The positions cluster around the caster in world space. The vectors
themselves have lengths 34–60 and do not represent unit directions.
OpenHalcyon uses X/Z as the authored simulation point for Idris B. The
client's Y also contributes to the initial projectile vector. Tests play
the original 37 successful throws through the input handler.

Learning index 1 on an authenticated, registered native control seat
spends an available skill point before confirming. Repeated learning in
the same simulation tick receives no additional grant. Point casting uses
the simulator's target, range, resource and cooldown checks. Only an
authoritative release emits 0x0416 to the originating connection. All 15 observed accepted point-cast inputs first received a byte-identical 0x0412 on their originating connection. The room confirms that input at acceptance, including when a later interruption cancels the windup.
An interrupted windup before payment has no 0416. A stun during the
subsequent six-tick launch delay can suppress the 040F after payment.
See [Chakram](native-projectiles.md#aral-idris-chakram).

## Lance

The [75 paired dashes](../crates/game/src/modes/aral/fixtures/aral_lance.tsv)
in two ARAL streams preserve the original `0416`, origin `042E`, `0403`
and `043E` pause bodies. A debit on resource 3 precedes the play. The
client receives the stamina pause before movement.

| Action | Motion | On landing | Stamina pause |
|---|---|---|---|
| Impale | 4.5 units in 0.7 s | Resolve damage, then immobilize surviving targets with 748 | 752 for 2.1 s, bits `4033` |
| Combat Roll | 5 units in 0.6 s before range bonuses | Grant 739 for one empowered attack within 2 s | 752 for 1.9 s, bits `3f99` |

The landing indicator uses template 387 and untimed effect 753. Two
Impales stopped short at 1.5 and 4.284 units yet retained their full
travel time. The room tests the line at landing. It uses a half-width
of 0.8 plus the target's collision radius, an estimate that the captures
do not establish. Recovery lasts 0.1 s on a hit. A miss adds 740 for
0.7 s (bits `3999`) and triggers the Missed flyout.

The base stamina pulse is 2.5 every 0.1 s. Gythian Wall replaces a
pause with half-rate regeneration. The two-second guard is cancellable
by movement, attack or another accepted cast. A rejected command leaves
the guard in place.

Both archived ARAL games use [747](../crates/game/src/modes/aral/fixtures/lance_attacks.tsv)
on all 181 basic swings. Its third extension word identifies the target.
Each swing refreshes the 4.4 s lock. All 82 recorded interruptions name
the first instance in that sequence. A cast sends one cancellation.
The 48 other interruptions each send two identical cancellations. The
host uses target death or a distance beyond the 7-unit lock for this
second path. The recordings lack continuous positions for some targets.

Within a 120-degree arc, the lock reduces damage by 20% plus 0.12%
per CP, capped at 50%. The active 741 faces the cast direction and uses
60% plus 0.15% per CP, capped at 90%. Towers receive half the reduction.
The [160 incoming effects](../crates/game/src/modes/aral/fixtures/lance_guard.tsv)
use 743 on Lance. Its first float measures the direction from the
attacker to Lance. In 62 cases the last recorded positions reproduce
the angle within 0.0001 radians. The other cases include moving actors.

[Gythian Wall](../crates/game/src/modes/aral/fixtures/lance_wall.tsv)
applies 749 to 50 targets, including three enemy towers. The 45 launches
add 34, then 750 on the 28 terrain contacts, then 0403 and the origin
042E. Of those launches, 42 move parallel to the cast, one starts
against terrain and two have a different heading followed by effect 19.
The host estimates the sweep with a 4.5-unit forward semicircle plus
the victim's radius. In ARAL 02 #9309..9409, Amael stands 4.43 units
from the aim point. The 0.265 s flight interrupts his charge 0.2 s
after launch and starts a 12 s cooldown.

Each victim resolves the crystal component first (0.8 × crystal
power) and the weapon component second (rank damage + 0.6 × bonus
weapon power). Both health impacts use word 10. In 00 #93954..55,
the lane unit takes 43.63636 and 220. At rank two, the +45 and +10
from 02 #2677 and #2710 give 148 on the lane unit (#11360).
Against Amael the same hit deals 102.06896 and heals Lance for
10.206896 before 749 (#9320..24).

All 31 hero contacts include two pairs of 62, even the 22 with
weapon damage alone. At #71576..86 Shroud blocks both components.
Each opens its cooldown and 342 before the two sight grants and
Idris's 826. Only 749 follows. The [room test](../crates/game/src/abilities/aral_input_tests/fields/dash_projectiles/lance.rs)
keeps the same level-eleven Idris and his +95 shield item for the next
cast. With Shroud on cooldown the two hits at #73771 and #73775 deal
17.67943 and 125.38470. Each of the three towers receives
two single grants of 62. None of the other 16 targets gets 62.
One of these, actor 10190 at #50338, has only 749. Its type and
the cause of the absent damage are unresolved.

Reinforced Walls applies 757 and a resource-4 delta to each recipient.
All 29 [allied grants](../crates/game/src/modes/aral/fixtures/capacitor.tsv)
then trigger 356 and 19 also trigger 355. The 19 overdrive casts add
untimed 742 after those grants. Lowering the guard clears 741 and 742.

The main strike uses word 5, then secondary hits use 69. Secondary
impact effects precede the primary effect (166 ordinary 744 and
40 empowered 746). Each empowered victim then receives Combat Roll's
full bonus. In ARAL 02 #29051..29073, 125.9091 bonus WP gives a
37.77273 weapon hit before the 100 crystal hit on the lane unit.
The crystal word is 1 following a weapon bonus, otherwise 5.

An opposing Bright Bulwark can interrupt either dash before landing. The
host stops the slide at the last legal point, releases the movement lock and
suppresses the remaining travel and landing effect. A shorter segment
clipped by static terrain still reaches its scheduled landing.

## Caine

The [opening sequence](../crates/game/src/modes/aral/fixtures/aral_caine_opening.tsv)
and [ammunition changes](../crates/game/src/modes/aral/fixtures/aral_caine.tsv)
come from ARAL stream 01. The controller (1215) precedes the first reload.
In both 01 and 07 the empty state lasts about two seconds. The initial
reload clears attack overrides 8, 9 and 10 before granting six rounds.
Equipping Double Bullets cancels the old clip, repeats the empty state,
then grants twelve rounds before clearing the overrides. The timed opening
is enabled in ARAL. Other modes start with the selected capacity.

* Peacemaker uses an extended 1203 or 1204 grant. Each released bullet
  changes its remaining stacks with `0443` against the original instance.
  Zero changes all three attacks to NoAmmo (selector 3). A repeat attempt
  during 1206 displays Reloading. A and C cannot fire on an empty clip.
* Triple Tap spends up to three rounds 0.1 seconds apart. Last Rites spends
  one. A hit reduces Once More by one second. Triple Tap applies a two-second
  slow to surviving targets. Last Rites distinguishes passthrough and blast
  effects. The blast does not grant a second cooldown reduction.
* [Once More](../crates/game/src/modes/aral/fixtures/aral_caine_dashes.tsv)
  travels 3.9 units in 0.3 seconds. Two of 30 dashes stop short. In all 30,
  the length from the planar origin to the full three-coordinate destination
  divided by wire speed gives 0.3 seconds to within a microsecond. Reload
  happens on release. Its extra rounds use half-float `7c00` (positive
  infinity). Snapshots use the actual balance and the usual −1 sentinel.
* Learning Last Rites installs [1212 on enemy heroes](../crates/game/src/modes/aral/fixtures/aral_caine_markers.tsv).
  The host uses the ability's execution threshold for 1213 and cancels the
  indicator on recovery, including respawn. The exact client-side threshold
  comparison and a second camera's view of a hidden enemy remain unverified.

The [projectile bodies](../crates/game/src/modes/aral/fixtures/aral_caine_bullets.tsv)
use each receiver's caster slot twice. The two streams contain 192 Triple
Tap launches and 140 early stops. Eight Last Rites launches have no matching
stop. Only recipients that received a particular round can see its early
stop. The host uses the common lane collision height for Triple Tap. Seven
of the 140 observed stops have other heights. The [hit effects](../crates/game/src/modes/aral/fixtures/aral_caine_hits.tsv)
are separate from the launch and stop.

## Lorelai

Template 409 used learning indices 0, 1 and 2. In seven successful grants the
0x043A operand equaled the requested index (two A, four B, one C). Six A and
five B point requests had matching 0x0416 releases after 35–142 ms. Their
distances from the latest reported caster position ranged from 5.27 to 8.00
and 4.71 to 10.00 units respectively. The C request named another hero on
the caster's team. A 0x0415 carried caster, identical target and selector 2
55 ms later. The native input handler supports that allied-hero form.

## Witnessed grants and releases

Across seven complete ARAL recordings, the actor in the client's 0x0471
identifies its controlled seat. Initial full hero declarations supply the
other seats and their teams. Counts below include repeated actions.

| Server message | Controlled hero | Other allied hero | Opposing hero | Outside six hero IDs |
| --- | ---: | ---: | ---: | ---: |
| 0x0415 targeted release | 21 | 1,607 | 2,135 | 5,343 |
| 0x0416 point release | 15 | 215 | 654 | 2 |
| 0x043A learn grant | 24 | 104 | 189 | 0 |

An allied Idris accounts for 34 witnessed selector-3 point releases and five
operand-3 grants. Lorelai appears only on the controlled seat. The room
applies the shared release format to mapped skills from successful human and
bot simulation events. A team's current world view must contain the caster
and, for a targeted release, the target. A live authorized observer receives
the full view. The requesting control generation receives one confirmation
with the original point bytes. A replacement socket for that seat receives
no confirmation of the former connection's input. Skill-point expenditure
produces the public grant. Only the requesting seat receives its input echo.

## Ability charges

The independent H5810 replay audit observed 109 `0x0429` actions with the same
owner, ability slot 0, unsigned operand 4 and mode 1. The protocol crate reads
and writes its 14-byte recorded body and retains the trailing byte when decoding
a recording. The slot is an ability index. The neighboring `0x0428` timer action
uses a separate lookup key and a floating-point operand. The local Solo and ARAL
corpora contain no `0x0429` samples. The hosted abilities currently have no
verified charge-change trigger. [Replay field evidence](https://github.com/TurnaboutHero/vainglory-replay-decoder/blob/f4743be743564e3aadef1566499fe25d9d0f9ffc/vg/docs/COOLDOWN_EVENT_FIELDS_2026-10-14.md)

## Lorelai pool registration and lifetime

Across seven ARAL streams, all six observed Lorelai A point releases created a
compact `0x03F2` actor of template 410 at the exact release X/Z. The owner at
body offset 112 matched the caster. The six slots at offset 116 were 34, 29,
29, 34, 25 and 33. No other compact or full declaration reused any of those
slots during that pool's lifetime. Each pool received two `0x043E` applications
from the caster. Definition 949 arrived at release with duration bits
`0x3a66` (about 0.8 seconds). Definition 950 arrived 0.70–0.80 seconds later
with duration bits `0x4800` (8 seconds). Each pool received `0x0430` with
source `0xffffffff` at 9.02–9.28 seconds after release, followed by both
`0x0431` and `0x040B` at 12.82–13.05 seconds. The recordings show actor
destruction without a corresponding explicit buff removal.

All six belonged to one caster, observed from that player's connection in one
match. Each declaration had eight per-view `0x042B` records with different
mask operands. The capture establishes the caster's slots and timestamps.
The other viewers' streams, registration on first sight, and the binding of
the two opaque birth words at offsets 88 and 92 remain unverified.

ARAL 04 has eight snap hits and 145 periodic hits across the six pools.
The [contact samples](../crates/game/src/modes/aral/fixtures/lorelai_contacts.tsv)
cover a hero and four lane minions. Both types of damage use
`0x041E` word 458 with crystal damage. At #70700–70733 four lane minions
each receive a stun, position correction and controller cancels. All four
snap hits then precede 950 on the original pool actor and the first four
periodic hits. At #23940–23946 the victim is a hero. Each hit has its own
pair of reciprocal 62 applications. All 23 hero hits have that pair.

An enemy who enters Fish Food after the snap can take periodic damage
without being stunned. At #65614–65616 both directions of 62 precede
the 458 impact. The two visibility rows at #65640–65641 change the
relevant masks from `01` to `03`. The [two-seat test](../crates/game/src/abilities/aral_input_tests/fields/lorelai.rs)
also moves Lorelai beyond ordinary sight before the enemy enters.
Both views receive the contact. At the initial snap the controller
interrupts precede damage for the entire wave, including on an observer.

The caster steps into Fish Food actor 7020 twice. Each of eleven extended
947 applications carries one stack, duration bits `0x3266` and that actor
in the third extra word. A flat crystal-power delta of +70 follows the first
application in each window. The inverse delta follows the last application
by roughly 0.2 seconds. Rejoining during this interval restores the active
marker after the child declaration. The full hero spawn carries the bonus.

Five observed Lorelai B releases each preceded a template 411 at the cast X/Z
by 0.9–1.1 seconds. Six template 411 actors appeared in total, including one
without a matching B request. All six died 8.38–8.47 seconds after birth.
The single observed C release targeted another living ally. In the caster's
stream the targeted `0x0415` preceded `0x043E` definition 954 in the same
timestamp group. The application repeated the release's source and target,
carried a distinct instance ID, duration bits `0x4400` (four seconds), and six
zero padding bytes. The next record increased target stat 4 by 500.
No target impact or death occurred during the following 4.1 seconds.
At #22868–22870 a Splashdown child at the ally's later position receives
951 immediately before the barrier delta of −500. Across all six Splashdown
pools the recording has 137 enemy slow applications (952) and 221 ally speed
applications (953). Both use fresh compact instances with duration bits
`0x3266` at 0.1-second intervals and include lane minions.

For ARAL the host emits this application on the authenticated caster's
issuing connection after the successful release, using a fresh world
instance ID. The simulation reports it when a base four-second veil takes
effect on another ally with no remaining barrier. The archive supplies no
comparison for refresh, empowered veil, early shield depletion, self-cast or
the target's own view. No explicit duration update, cancel or timeout in the
seven matches referenced any instance of definition 954.

Across all nine TCP captures the lossless codecs reproduced 44,346 short and
17,018 extended applications, 385 duration updates, 1,398 explicit cancels
and 18 timeouts. Matching by target and instance also yielded zero mutations
for definitions 820 and 949 through 953. Across two matches, all 38 witnessed
Idris B releases coincided with definition 820 on Idris. The other 25
are nine Shroudsteps and eight Shimmer Strikes with a pause both on
attachment and on detachment. Each pauses resource-3 regeneration.

All 38 Chakram applications had source equal to target. The four caster-view
and 34 teammate-view releases shared the same stream timestamp and order:
`0416`, `042E`, `043E` definition 61, `043E` definition 820. All 63
instances of 820 had unique IDs within their own match. The 38 matched
applications carried duration bits `0x4066` (2.19921875 seconds) and six
zero padding bytes. No paired duration update, cancellation or timeout for
these instances was observed.

In all 38 pairs, definition 61 has the same source, target and duration as
820, and its instance ID is exactly one lower. In ARAL the host reserves two
consecutive world IDs when Chakram releases. The X/Z correction and the two
applications follow the release on the issuing generation's
connection and on the world streams of teammates who have the actor in view
and registered. The host records the self-application from those streams.
Opposing seats, observers and Solo lack an original recipient sample for
this action. Early interruption consumes no instance, and late entry does
not recreate expired applications. The host handles stamina independently
of the visual instance. The precise vision range of 61 remains unverified.

## Cooldown keys and initial state

On the first scene, the host sends the observed `048A` cooldown definitions immediately after each supported hero's `03F3` declaration. The records include emotes, withdrawal, hero abilities and additional action keys, in the order recorded for that template. Recognized keys use FNV-1a over the case-sensitive Android definition name. Unknown keys retain their exact integer value. Cooldown initialization does not grant ranks, activate a talent or start a simulated cooldown.

| Original source | Hero declarations | Distinct templates | Original rows | Rows after deduplication by template |
|---|---:|---:|---:|---:|
| Seven bidirectional ARAL matches | 42 | 30 | 322 | 228 |
| First chunk of one Solo match | 10 | 9 | 79 | 72 |

Every hero's records immediately followed its declaration at the same recorded timestamp. Repeated templates agreed byte for byte within each mode. Seven templates also appeared in both modes with identical initializations. Subsequent Solo chunks can include items and changed timers. The host sends the template's initialization only during the initial scene, before live grants and item use. The replay writer accepts only the observed combinations of key, initial value, configuration value and flags for a hero actor.

The regression reconstructs the arrays from the production encoder. In ascending order by template, it hashes the two-byte big-endian template ID, one byte of row count, and bytes 4 through 21 from each consecutive same-actor `048A`. The SHA-256 values from the original recordings are `7f7c078337111ee4803bac3b030dcd18884f1443353db2e7db08db48c1a239bd` (ARAL) and `ca7626305d8c7a483cdb0acf6bd448eb5398fa581e300fbbf12ea592953dd05b` (Solo). Scanning all 930 decrypted OBB CFF0 files resolved ten additional per-hero cooldown keys in `profiles.rs` (`Petal_C_RecastDelay`, `CancelWhirlwind`, `Baron_C_RecastDelay`, `Skye_C_RecastDelay`, `Reboot`, `Blackfeather_C_RecastDelay`, `Lorelai_B_RecastDelay`, `Shin_A`, `Shin_B`, `Shin_C`) as well as both previously unresolved item cooldown hashes (`0x1b184adf` = `Ability__Item__HealingFlask`, `0xdb161949` = `StormguardBanner`); only `0xd60c580b` (present in a static table at `0x1ad11d4` in `libGameKindred.so`) remains unnamed. [Template profiles](../crates/game/src/abilities/cooldowns/profiles.rs) · [Production encoder and regression](../crates/game/src/abilities/cooldowns.rs)

The same seven matches contained 2,000 modify-cooldown records. Across six Lorelai A, five B and one C releases, the caster received no such records for her actor throughout either match. No Idris B key occurred in the 44 changes on his own actor or the 127 on the remote Idris. The only changes coinciding with any of the 38 B releases within 120 ms were two relative zero operands on Idris **A and C**. No same-owner sync occurred within 100 ms of any of the 50 releases. The static receiver selects a relative operation for mode zero and a direct operation for nonzero mode. The charge opcode uses an unsigned slot index and operand. None of these observations supplies a B/ABC start or expiry packet, a late-join nonzero countdown formula, or a teammate cooldown subscription.

The simulation still writes an independent tick deadline on successful release. It charges the effective cooldown after equipped reduction and rejects a new cast until that tick. Interrupted or rejected releases leave the deadline unchanged. [Independent cooldown and charge receiver study](https://github.com/TurnaboutHero/vainglory-replay-decoder/blob/f4743be743564e3aadef1566499fe25d9d0f9ffc/vg/docs/COOLDOWN_EVENT_FIELDS_2026-10-14.md)

## Shin empowered follow-ups

Shin's empowered cast opens a second input on the same skill. An inactive
follow-up must leave damage, cooldowns and both players' cast streams
unchanged. The two-peer regression fills heat using ordinary casts, waits
for the skill to be ready, then verifies these transitions.

| Warm-up casts | Primary | Replacement in `041A` | Follow-up |
| --- | ---: | ---: | --- |
| B, C, B | 0 | 3 | `0416` point |
| A, C, A | 1 | 4 | `0416` point |
| A, B, A, B | 2 | 6 | `0415` self and one `0419` effect |

Each follow-up clears its override once with `041B`. Repeating it after
the window closes has no effect. The skill definitions and host tests
support these forms. The Solo recording and three decoded ARAL previews
used for the selector comparison contain no Shin casts.

## Skye Forward Barrage

The client's second Skye tip describes screening by minions and monsters.
Piercing Barrage explicitly grants penetration. An ordinary shot stops
on the first eligible unit along its path. When units overlap a single
simulation step, the host compares distance to first contact with the
collision circle and breaks ties by actor ID.

The bot checks the same geometry against visible units before aiming.
A hidden enemy can intercept the shot without changing the bot's choice.
Piercing Barrage permits multiple hits along the line. These checks cover
unit interception and leave damage multipliers unchanged.

## Ardan, Blood for Blood

`ardan_strike.tsv` contains the 31 selector-1 target plays by Ardan 1500
in ARAL 04. The capture includes server plays. The control tests reconstruct
the 0x0411 requests from each tested 0x0415 and exercise the room input path.

* All 31 plays have an immediate 0x042E. Of these, 27 add a speed-18
  0x0403 dash and a second copy of the launch position. In the opening
  strike (#3513–16), Rona's recorded position is unchanged between
  #3454 and #3534. The destination lies two units short of her. Against
  turret 2014 (#90463) the distance to its center is 3.1 units. The host
  uses 2.6 against minions from #86703. This is the only dashing minion
  contact and Ace is active, so the ordinary minion distance remains
  uncertain.
* The landing deals a weapon impact (word 15, type 0) and a crystal
  impact (word 3, type 1). Hero contacts grant reciprocal 62s before
  the weapon hit. Three minion contacts have no 62 and the turret has
  one, targeting the turret. Knockout Punch supplies the 10% bonus in
  these samples. Overdrive adds a further 15% to both components. The
  undefended minions in #31023–24 and #45497–98 take 146.3 / 264 and
  182.16 / 455.4, respectively.
* The 28 recorded knockbacks use speed 20, the victim's original 0x042E
  and buff 34 for the actual travel time. A wall shortens the first
  knockback to about 1.48 units. The full slide lasts 0.5 seconds.
  All 31 landings set the shared attack timer to 0.49 divided by attack
  speed, including the Bonesaw and Weapon Infusion increments. The
  ordinary attack at #3675 separately reduces B by 0.9 seconds (#3676).
* On Rona, the two hits each add Bloodrage immediately after 0x041E.
  Her level-four health with Stormguard Banner (#1975–76) is 1414.84.
  The two observed gains are 35 times 116.5 and 180 divided by that
  health, before Knockout Punch or armor. The ordinary swing uses 117
  instead of the fractional 116.5, followed by the B reduction and
  Rona's 2.89432 gain.
* Against Ringo with Crystal Infusion, the weapon hit at #51421 deals
  211.3669. The first 265 and its armor change precede the crystal
  hit for 272.9892. The reciprocal 62s keep the hit visible even when
  the slide finishes beyond ordinary sight. On tower 2014 each hit
  also produces a 197 on Ardan, before the 265 and before the timer
  respectively (#90482–89).
* With Bonesaw, the host applies pierce to the remaining armor in
  Casual ARAL. In #84236–84587 the six regular swings use 331 weapon
  power against Rona's 85 armor with 20% pierce. Each stack lowers
  the base armor by 10%, raising the hit from 197.0238 to 247.0149.
  At five stacks the next 265 replaces the oldest application and
  carries no additional armor change. The Solo queue retains its
  shared expiration and previous defense calculation.

The host fixes the dash destination at release and resolves the selected
actor at landing. It models the minimum travel as two ticks and the
short-dash threshold as 0.3 units. The shortest nonzero dash against
a hero covers 0.40 units from an initial separation of 2.40 (#66571).
The stationary 0x0403 at #85062 and the precise transition between these
cases remain unexplained. Knockback endpoints near a wall use the host
ground mesh, with a four-millimetre tolerance for the opening sample.
The extra tests that unequip the talent, add a Crystal Bit, kill the
target in flight or interrupt the dash with Bright Bulwark exercise
simulated conditions outside the recording.

## Rona's Bloodrage on incoming damage

`rona_bloodrage.tsv` preserves the gains up through the first full
meter in ARAL 04. The attacks at #4349 and #4438 fill or refresh it.
The tank minion's 16 weapon power still grants +0.3958045 (#4459).
The server caps the stored amount and sends the full increment. The
lead and ranged minions use 47 and 14 power (#4551 and #4657).

The same rule uses the launch operand on ranged attacks. At level 12,
Rona has 2713.08 HP with the Banner. Four consecutive shots by tower
2006 deal 220.1807, 357.7936, 495.4065 and 495.4065. Each awards
3.87014 before the next 193 application (#60058–60834). After four
seconds outside tower range, the next shot again deals 220.1807 and
grants 3.87014 (#61432–34). The host
carries the nominal amount through the swing or projectile, so armor
changes in flight and the turret multiplier cannot change this gain.
Older periodic effects without a separate raw amount use the damage
passed to the hit handler.

### Into the Fray and contact sight

In [ARAL 04](../crates/game/src/modes/aral/fixtures/rona_sight.tsv),
Rona's leap and rupture use word 74 with crystal damage. Red Mist uses
the same word with weapon damage. All 48 hero hits have two grants
of 62, one in each direction. The 26 structure hits have one each,
on the target alone. The 44 lane unit hits have none.

The [tower replays](../crates/game/src/abilities/aral_input_tests/fields/rona/sight.rs)
cover all nine crystal hits. Each applies the full rank amount against
the tower's current shield and receives 197. At #50666 and #50862,
110 and 180 against 45 shield yield 75.86207 and 124.13793. The tower
grants no Bloodrage or fortified health and receives no slow.
Both hits reach a tower center 2.84 units away. Only the landing reaches
3.21 (#61353 and #61524), and neither reaches 4.19 (#57299 and #57458).
The host adds the tower's collision radius to the landing radius and uses
3.0 for the rupture's tower check. Both cutoffs are estimates.

On a hero, landing grants Bloodrage after the hit and any Julia's Gift
(#6345–50). [When Shroud blocks it](../crates/game/src/modes/aral/fixtures/blocked_vamp.tsv),
the two grants of 62 still precede the gain (#93434–37). The opening
Foesplitter strike triggers Shroud twice, once per component. Only the
weapon hit grants 62 and repeats the Serpent Mask count (#98957–68).
Red Mist also repeats the count after both sight grants (#84624–27).
The [room tests](../crates/game/src/abilities/aral_input_tests/fields/rona/shroud.rs)
check the same order for both players. The original capture is from
Ardan's seat.

### Red Mist (C)

The [ARAL 04 frames](../crates/game/src/modes/aral/fixtures/rona_red_mist.tsv)
cover six channels by Rona 1501, viewed from Ardan 1500. The
[room tests](../crates/game/src/abilities/aral_input_tests/fields/rona/red_mist.rs)
reconstruct requests from the recorded plays. The first play (#25358)
precedes reveal 61, channel 579, a one-second `CancelWhirlwind` timer
and fortification 580. The opening gives two separate 0x041D grants of
50/100/150 health by rank, with a 0x0443 stack change between them.
One additional layer follows each second. The six final counts are
4, 6, 3, 4, 6 and 7.

Rona prepays 12.5 Bloodrage at activation. The first damage follows
at the half-second boundary. Each full hit uses half of
`250/350/450 + 1.7 × bonus weapon power + 1.2 × crystal power`.
The crystal coefficient comes from the ability table. This capture
tests the weapon term across 44 full hits on heroes, minions, turrets
and a crystal. Minions take half. Each pulse samples power once. At
#84721 Ardan takes 125.7644, Breaking Point gives +5 at #84724 and
the crystal still takes 327 at #84728. Its next hit is 331.25.
The host checks the 1.9 radius against the target's collision radius
and preserves structure guards. Exact contact limits remain inferred.

Four channels exhaust Bloodrage. Closing removes 579, sets the C
cooldown and gives 580 one second to expire. The prepayment counts
are 5, 8, 4, 5, 9 and 10. The final paid hit follows an absolute
0x041D reset of resource 3. Any elapsed fraction past its deadline
lands before that reset (#71814–38, #85411–19). In the fifth channel
Ardan's 0x041D meter advances by 9.382465 seconds between #70879
and #71865. Six cooldown reductions account for 4.8 seconds. The
remaining 4.582465 seconds agree with nine full pulses and the
0.082467 seconds inferred from the 31.172714 minion hit. This timing
cross-check uses the full recording. At 20 Hz an exact deadline
produces only the paid hit. Manual cancel (#51087) and a B release
(#60275) pay out elapsed time since the last boundary and preserve
the remaining Bloodrage. The cooldown starts on closure. At 15% and
20% reduction the recorded 0x0428 values are 10.625 and 10 seconds,
which give a 12.5-second base across all three ranks.

## Reim and Frostguard

ARAL 01 (`8033dd36`) shows Reim from Kinetic's seat. The tests in
[`fields/reim`](../crates/game/src/abilities/aral_input_tests/fields/reim.rs)
use the recorded release parameters to construct local requests. The
capture establishes what the witness received. It does not supply the
original Reim player's requests, a second viewpoint or a reconnect.

The fortified-health change precedes each weapon or spell impact. Packet
3654 grants 15.015 on a 100.1 weapon hit against a hero even though the
hero loses only 72.2024 health. Packet 7832 grants 2.5025 against a lane
minion. The host uses 15% and 2.5% of pre-mitigation damage respectively,
with a one-point minimum for small pulses. On spell hits against heroes,
the paired definition-62 sight grants follow the gain. In packets
43169–43176 the pair also precedes Spellfire's two applications.

A basic attack applies a four-second Frostguard mark and a 0.6-second
slow. Repeated attacks replace the markers while keeping the next damage
pulse scheduled. A full half-second pulse uses
`(40 + 10 × level + 1.8 × current crystal power) / 8`. The purchase in
43465–43529 affects the next pulse. The host approximates a fractional
last pulse at 20 Hz. The [Frostguard samples](../crates/game/src/modes/aral/fixtures/reim_frost.tsv)
also include the two markers on a lethal swing.

### Chill Winds (B)

The Android ability text identifies an area burst centered on Reim, with damage and immobilization on nearby enemies and reduced damage to minions. The local ability-definition study independently links B (ability index 1) to the damage and `Buff_Reim_Immobilize` definitions. This index belongs to the ability table. The archived clients supply no Reim input selector.

All twelve `0419` records in the seven ARAL streams came from a single Kinetic perspective watching Reim (template 266). Each effect referenced Reim and carried the FNV-1a key of `Effect_Reim_B_AOE_Range`. Every effect paired, in order, with a distinct preceding Reim `0415` using target `ffffffff` and selector 1. These were all twelve such releases in that stream. Nine pairs shared a receive timestamp and the remaining three were 93–101 ms apart. The nearest Reim position update lay within 1.12 world units of each effect center. Eight effect timestamps also had one or more damage records credited to Reim with impact code 74. Four had none, so a successful hit cannot be required to display the range effect.

With the supplement installed, players through the simulation command API and bots can learn and cast Chill Winds on themselves. At ranks 1–5 its self-centered radius is 4.5, cooldown is 12/11.5/11/10.5/10 seconds, cost is 60/65/70/75/80 and root duration is 1/1/1/1/1.5 seconds. The named damage is 60/100/140/180/220 plus 60% crystal power. Rooted actors can still attack in range or use stationary abilities. Waterwall clears the movement impairment. The six rank-two impacts on lane minions deal half the base damage. Nearby Winter Spire damage independently establishes crystal power of 41.25 and 178.75 at those two purchases, yielding exactly 62.375 and 103.625 respectively.

All twelve effects reached a teammate. The [recorded sequences](../crates/game/src/modes/aral/fixtures/reim_winds.tsv)
contain the resource debit, `0415`, and one 2.2-second self-reveal
(definition 61), including the miss at 9796–9800. The `0419` effects all
have height bits `3d192e1f`. In ten cases the final float agrees within
0.00015 radians with a nearby displacement angle atan2(ΔZ, ΔX). The other
two paths do not yield an equally close heading. The host sends the
release to registered viewers who can see Reim and to full-field
observers. With a measured heading it also sends `0419` before damage.
Delivery to Reim and visible opponents is a host policy.

All fourteen `043E` roots (definition 654) in seven sessions came from
Reim and lasted one second. Seven target heroes and seven target lane
minions. Thirteen have matching damage with impact code 74. Each root is
immediately followed by a `042E` position for its victim. In 43337–43364
all five damage records precede the first root. No explicit removal was
recorded. The host associates each application with the movement
impairment so a cleanse can end it early and a rejoining viewer receives
only the time left. Rank five uses the 1.5-second duration from the table.
The recording does not establish its wire duration.

### Winter Spire (A)

In one of the seven ARAL archives the recording seat witnessed 38 point releases
from Reim (template 266) with selector 0. Of those, 24 had a preceding server
0x0412 within 0.5 seconds containing the identical 13 coordinate/selector bytes.
The seat received five 0x043A grants for this actor with operand 0. The native
position vectors are world points, with planar lengths from 2.62 to 69.74.
Their vertical component includes zero and small terrain heights. The local
simulation uses the observed zero-height form.

Winter Spire is the first ability entry in the Reim asset. Its tooltip names
two damage blocks, whose 32-bit FNV-1a headers match `Damage First Hit` and
`Damage Second Hit`. The first hit deals 60/100/140/180/220 plus 80% crystal
power. The shatter deals 80/140/200/260/320 plus 160%. Both test the current
occupants of a two-unit circle. The asset gives 0.5 seconds to the first hit
and another 1.0 second to shatter. Reim-attributed 0x041E damage in the
recording peaks around 0.4 and 1.4 seconds after the 0x0416 release. The host
uses a two-tick windup, then eight ticks to impact and twenty more to shatter.

For a lane minion with zero shield, subtracting twice the first hit from
the second cancels the crystal power term. Fifteen paired same-minion samples
at ranks 3–5 give a damage multiplier of 0.5; one yields 0.213. These pairs
require a single same-source impact on that minion in each of the 0.30–0.57
and 1.25–1.58 second windows after a release. This supports the ordinary
half-damage rule. The outlier's individual cause is unknown.

### Valkyrie (C)

In the [Valkyrie sample](../crates/game/src/modes/aral/fixtures/reim_valkyrie.tsv),
33379–33381 show the point release, position and self-reveal. A warning
actor appears at 33430 and receives its own timed marker. The host waits
eight ticks from release to warning and fourteen more to detonation. The
victim's distance at detonation determines damage, slow duration and the
inner stun. At the position of packet 33531 the local regression checks
the exact duration bits of 33528 and 33530. At three units it checks for
a slow without a stun. At 4.5 units neither damage nor control applies.
The latter two positions are local test cases.

## Interpreting ability coverage

The 57-hero advertisement and 61 static hero entries count different
catalogs. The slot table below identifies the available actions. A rank
grant alone cannot establish a cast sequence or its combat effects.
Evidence varies by hero and by viewer. For example, ARAL 04 supplies
Karas's own point requests while ARAL 01 supplies Reim's witnessed
releases. Local replay tests check the host against those specific
observations. They do not establish every hero's native client behavior.

### Recorded casts and impacts

The [ARAL control tests](../crates/game/src/abilities/aral_input_tests/fields)
remap scene-local actor, slot and instance numbers. Where a test feeds
the original caster position or a later victim position back to the host,
it checks the resulting messages and leaves path prediction untested.

| Hero and sample | Recorded behavior checked by the host tests |
| --- | --- |
| Karas, ARAL 04 | 28 Gust, 16 Twister and seven Devil's Dust releases produce 92 directed shots. Each release grants Mistral Speed for five seconds. The tests move Karas to the recorded firing positions between blades and stop the interrupted volley at death. |
| Magnus, ARAL 06 | Twelve Mystic Missiles and seven Chrono Bindings issue directed shots. The Oblivion release uses the point without a matching directed shot. The mark check precedes a missile split or a cooldown change. |
| Vox, ARAL 06 | Nine Sonic Zoom requests pair selectors 0 and 4 with one movement. Pulse marks targets as the wave reaches them. Its extended slow carries the fraction in the first extra word. Contact refreshes, Resonance and the slow have separate lifetimes. |
| Celeste, ARAL 01 | The 54 field requests include out-of-range aims. The star and its collapse use separate timers. A supernova declares the new star and detonates the original. The two Solar Storm waves have distinct impact sequences. |
| Varya, ARAL 00 and 07 | The first chain beam uses impact word 1, secondary hops use 0, the spear and arc beams use 74 and the storm strikes use 10. A hit on a fallen primary can still precede a hop without another health debit. |
| Amael | The tests separate the initial charge, released dash, interrupted charge and empowered follow-up. They check the travel order of contacts and restore the surviving meter independently of the temporary weapon bonus. |

In [Karas's recording](../crates/game/src/modes/aral/fixtures/karas_casts.tsv),
5552 and 5618 are Gust's own 1352 markers. Across the full match nine last
1.75 seconds and five last 2.25 seconds. The generic slow (35) never
appears. The paired sight applications precede the hit on each hero.
In [Varya's concurrent actions](../crates/game/src/modes/aral/fixtures/varya_concurrent.tsv),
85394–85401 and 85437–85440 share an attacker, a victim and a receive
timestamp. The first group includes Alternating Current and weapon vamp.
The storm marker and its two sight grants belong with the later crystal
impact. A shared timestamp alone cannot identify which impact owns a
marker.

### Anka takedown refresh

A hero kill or assist refreshes Execute Strike and Shimmer Blade as
described in [Update 3.5](https://www.vainglorygame.com/news/update-3-5-anka-eviscerate-enemies-elusive-assassin/).
For a running timer the server sends a single 0428 SET to zero for each
refreshed ability. Anka's A uses key `232a20b9`. A lethal dagger cannot
open a blink to a dead target. The perk clears any earlier blink so
its window cannot later start a stale timer. The ordinary perk and
the all-slots talent can overlap. Only the timers that actually reset
produce messages. This encoding is covered by the hosted caster and
ally streams. No Anka takedown appears in the seven ARAL captures.

### Supplemental Bot skills

The room selects heroes from the advertised hero list by seed and seat. With the supplemental definitions installed, the normal learn and cast commands drive these Bot skills.

| Hero | Authoritative skill | Other modeled active slots |
| --- | --- | --- |
| Catherine | **A, Merciless Pursuit.** Self-cast resets the basic-attack timer and grants timed movement and melee reach bonuses. The next released basic against a hero, lane minion or neutral inside the window deals bonus crystal damage and stuns once. Overdrive increases the window and stun duration. | B Stormguard and C Blast Tremor, detailed below |
| Yates | **B, Overwhelm.** After charging for 1.5 seconds, Yates damages and stuns enemies within 3.5 units of his position at detonation. Allies, structures and units across a blocking wall are excluded. Overdrive increases the stun to one second. | A Wolf's Maw and C Iron Mandate, detailed below |

Both use the supplied rank costs, cooldowns and crystal ratios. The host uses its one-tick self-cast release, stun interruption rules and shield mitigation. Yates's asset lists an additional movement-strength variable whose timing and units are absent from both B tooltips. The model uses his normal movement during the charge. Native client selectors and dedicated presentation messages still require directional wire evidence.


* **Catherine B, Stormguard.** For four seconds it burns nearby enemy units. A single incoming hit exceeding 7.5% of unbonused maximum health caps at that threshold, reflects the excess across up to three nearby enemies, and subtracts 0.2 seconds from the remaining duration. Base health includes level growth. The host samples the burn once per second, checks the hit after mitigation and before temporary barriers, selects the nearest three eligible targets and mitigates the reflected share as crystal damage. Reflected damage cannot recurse. The tooltip establishes the cap, split and duration loss; these ordering and tie-breaking choices are local.
* **Catherine C, Blast Tremor.** The directional release uses the shipped range, windup, damage, silence, post-cast lock and self-reveal durations. A silenced target may still move or make basic attacks. The description specifies a forward cone; the host uses a 90-degree opening because the supplied fields contain no angle.
* **Yates A, Wolf's Maw.** The flail advances along the aim direction at the shipped speed and stops at the first enemy body it intersects. The first hit deals crystal damage once. Successive ticks pull the victim toward Yates at the supplied pull speed, bounded by the walkable segment. The host uses each target's collision circle and interprets the magnitude of the signed pull offset as the stopping distance in front of Yates. The supplement supplies no flail width.
* **Yates C, Iron Mandate.** The jump channels for one second and can be interrupted before release. Landing uses the chosen ground location, bypasses intervening ground obstacles, damages and slows enemies, and grants nearby allied heroes a barrier. A pending Overwhelm whose delay expires during the jump waits for landing. The barrier uses its named rank amount and 125% crystal-power ratio. The separate 8% health-ratio field has no identified base in either tooltip and is excluded from the barrier calculation.

These four skills share the existing Bot command, energy, cooldown, visibility and damage paths. Their dedicated native presentation and client input bindings still lack independently verified selectors.


### Lyra A, Imperial Sigil

In ARAL the [field](../crates/sim/src/heroes/native/sigil.rs) samples
its 3.5-unit radius every two simulation ticks (100 ms) after landing.
The meter starts at 1,000 with a nominal duration of 12 seconds.
An empty sample costs `1,000 × 0.1 / 12`. An occupied sample replaces
that cost with four times as much per affected hero. Injured allies
and enemy heroes count. A full-health ally does not add a share.
At #77089, #77104 and #77109 in ARAL 00, learning the next rank changes
healing on the next sample. The host retains the caster's bonus HP at
release. These fields contain no equipment change to test that choice.

The [balance samples](../crates/sim/src/heroes/native/sigil/charge.tsv)
cover 15 fields, four manual bursts and eleven natural endings. The
charge tests compare 254 debits and 25 burst heals bit for bit.
Subtract each debit in binary32. Three balances remain slightly positive
after nominal exhaustion. At the last sample the burst uses the balance
before payment and the client receives the full final debit.
The [pulse excerpts](../crates/game/src/modes/aral/fixtures/lyra_pulses.tsv)
also cover the order of healing, visibility and damage.

Reactivation costs no additional energy. The burst converts 30% of the
remaining healing budget. Injured living allies share it. A full-health
ally can still receive the displayed heal, as at #91057–91069. All
heals precede the decaying speed boosts, followed by enemy hero damage
and half damage to lane minions. Death closes the owner's recast while
the field continues to sample.

At #55171–55187, #55202–55206, #55250–55272 and #87868–87872,
the [room tests](../crates/game/src/abilities/aral_input_tests/fields/lyra.rs)
use the receive batch as the best available estimate of a simulation
step. An in-range hero defeated earlier in that step can contribute
one final share and marker. This cannot apply a second hit, repeat
the reward or keep the target visible on reconnect. A death one
step earlier contributes nothing.

### Lyra B, Bright Bulwark

The supplemental ability activates eight simulation ticks after self-cast and maintains a fixed circle of radius 5.5 at her release position for 60 ticks. It deals 80/160/240/320/400 plus 30% crystal power on activation or a subsequent eligible boundary crossing. Nearby enemies remain slowed by 30%, or 50% on overdrive. The slow lingers for 1.5 seconds, or 2.5 seconds on overdrive. The host applies the asset's 2.5-second immunity per enemy to repeated boundary damage. Walk orders remain valid. An opposing Yates cannot leap from inside or across the active wall. Bots use the same learned-rank, energy, cooldown and proximity checks. The separate orbit and zone lifetime and their capture coverage are documented in [ARAL orbit actions](aral-orbit.md).

Mobile Bulwark moves the combat circle with Lyra and extends it using its named duration modifier. In the one hostile witness recording, Lyra equipped selector 1 at level ten. The host accepts that binding only for a matching authenticated home grant. Clearing the selection restores the stationary field for new casts. The talent's separate passive crystal-power variable has numeric unit tag 6 without an independently verified calculation basis, so the damage calculation continues to use equipped crystal power.

### Lyra C, Arcane Passage

Both [recorded releases](../crates/game/src/modes/aral/fixtures/aral_lyra_portals.tsv)
use point selector 3. The two template 270 actors form before the initial
`0409` with flag zero. The caster arrives one unit beyond the aim along
the cast direction. Two 703 grants activate the ends in reverse order.

The [host test](../crates/game/src/abilities/hero_wire/tests/lyra.rs)
counts from creation. Lyra travels at tick 4, the gates open at tick 8,
opponents can cross at tick 28 and both actors retire at tick 178.
The same hero must wait 90 ticks between uses. Rejoining restores the
pair and each remaining duration. The exact crossing boundaries are
host decisions where the two captures do not exercise a transition.

### Adagio and Karas with supplemental combat data

* Adagio's Gift of Fire resets his basic-attack timer, heals the selected ally immediately and over three seconds, and ignites nearby enemies. Casting on himself also slows them. The host checks the burn radius at release, then follows each affected unit. Agent of Wrath resets the caster's basic timer and applies the named burn bonus only when its wielder attacks a target marked by that Adagio. Reapplication from the same caster refreshes the effect.
* Verse of Judgement uses the supplemental `Ability__Adagio__C` rank table. It channels for 40 ticks, then deals 800/1000/1200 + 100% crystal power within 9 units. The host checks enemy heroes, lane units and neutrals at release. Enemies still burning from that caster's Gift of Fire are stunned for 32/46/60 ticks. The caster fortifies up to 300/550/800 current HP during the channel. Each fortified HP covers two incoming damage after ordinary mitigation and barriers. The localized full description is keyed as `HERO_ABILITY_ADAGIO_FRIENDSHIP_DESC`. The publisher explained fortified health when it introduced this effect. [Update 1.14 mechanics](https://www.vainglorygame.com/vainglorylive/lunar-new-year-update-1-14-year-of-the-monkey/)
* The host charges 140/190/240 energy and starts the 100/80/60-second cooldown when protection begins. Interrupting or cancelling removes protection immediately and prevents the blast. This payment timing is a host policy. The normal simulator command and Bot decision both use a self-cast. A native client request binding for Verse remains unverified.
* Karas's Twister travels towards the selected point at the speed implied by seven units in 0.32 seconds. A wall, hostile Bulwark, root or stun can interrupt movement. Each crossed enemy takes the ranked damage at most once. The host tests swept collision circles for Karas and the target because the supplement gives no separate blade width.

## CFF0 AbilitySet slot indices (61 heroes)

The slot table includes 269 entries. To check its extent, compare the
Windows 102405 and Android 147219 PTCH records for each hero. In the
64-bit layout, the root pointer at byte 184 locates the array. Count
consecutive eight-byte pointers there and check the name pointers at
offset 8 within their destinations. Both clients have the same per-hero
counts. The separate attack array at byte 200 can also contribute names
to the supplementary definitions, so the length of that export alone
cannot determine the last slot.

Standard primary indices still allow later actions. Amael A and Inara C
both play a directional follow-up at index 3 in the April ARAL captures.
The name `Ability__Amael__A_Cancel` describes an action that actually
launches the dash. The table below focuses on shifted primary indices.

Each decrypted v7 hero `ActorDef` CFF0 record contains a contiguous `PTCH` pointer array of `AbilityDef` structs whose 0-based indices match observed `0x043A` grant operands and `0x0412` / `0x0415` / `0x0416` selectors (`Withdraw` / `Emote` entries sit outside this array, and `DefaultAttack` / `AltAttack` / `CritAttack` live in a separate `AttackSet` array). Across all 61 `HeroManifest` entries, 41 heroes use standard `(A=0, B=1, C=2)` indices and 20 heroes have shifted or sub-ability slots:

| Hero | A / B / C indices | Complete CFF0 `AbilitySet` order |
| --- | --- | --- |
| `Anka` | `0 / 2 / 3` | `[0] A, [1] A2, [2] B, [3] C` |
| `Baron` | `1 / 2 / 3` | `[0] QuickAttack, [1] A, [2] B, [3] C` |
| `Catherine` | `1 / 2 / 3` | `[0] A_DefaultAttack, [1] A, [2] B, [3] C, [4] B_ReflectDamage` |
| `Glaive` | `0 / 2 / 3` | `[0] A, [1] A_KnockbackDefAttack, [2] B, [3] C, [4] A_Talent_AfterburnAnyDistance` |
| `Grumpjaw` | `1 / 2 / 3` | `[0] B_FrenzyAttack, [1] A, [2] B, [3] C, [4] Eat, [5] C_SpitOut` |
| `Gwen` | `1 / 2 / 3` | `[0] PerkAttack, [1] A, [2] B, [3] C` |
| `Hero057` (`Miho`) | `0 / 1 / 3` | `[0] A, [1] B, [2] B_LeapOff, [3] C` |
| `Idris` | `0 / 3 / 4` | `[0] A, [1] A_Dash, [2] A_Blink, [3] B, [4] C, [5] C_LeapOff` |
| `Lyra` | `0 / 2 / 3` | `[0] A, [1] A_Detonate, [2] B, [3] C` |
| `Malene` | dual-form | `[0] A1, [1] A2, [2] B1, [3] B2, [4] C1, [5] C2` |
| `Ozo` | `0/1/2 / 3 / 8` | `[0] A1, [1] A2, [2] A3, [3] B, [4] B_QueueBounce, [5] B_Bounce, [6] B_Bounce, [7] B_EndingAttack, [8] C, [9] C_Finisher` |
| `Samuel` | `1 / 3 / 4` | `[0] EmpoweredAttack, [1] A, [2] A_Empowered, [3] B, [4] C` |
| `SAW` | `1 / 2 / 3` | `[0] Shank, [1] A, [2] B, [3] C, [4] B_Cancel` |
| `Silvernail` | `2 / 3 / 4` | `[0] DefaultFastAttack, [1] CritFastAttack, [2] A, [3] B, [4] C` |
| `Skye` | `0 / 2 / 4` | `[0] A, [1] A_Cancel, [2] B, [3] AlwaysDisabled, [4] C` |
| `Tony` | `0 / 4 / 5` | `[0] A, [1] A1, [2] A2, [3] A3, [4] B, [5] C` |
| `Varya` | `0 / 4 / 8` | `[0] A, [1] A_Default, [2] A_Quick, [3] A_Queue, [4] B, [5] B_Move, [6] B_Move_Default, [7] B_Move_Charged, [8] C` |
| `Viola` | `0 / 1 / 3` | `[0] A, [1] B, [2] C0, [3] C, [4] C2, [5] C3, [6] C4` |
| `Yates` | `0 / 2 / 3` | `[0] A, [1] A_Recoil, [2] B, [3] C` |
| `Ylva` | `0 / 2 / 3` | `[0] A, [1] A_Cancel, [2] B, [3] C, [4] Talent_ShatteredFang` |

This layout matches all captured wire grants and casts (`Hero009`, `Lorelai`, `Reim`, `Amael`, `Ringo` `DoubleDown = 3`, `Yates` `0 / 2 / 3`, `Idris` `0 / 3 / 4`) and establishes the shifted selector indices for currently simulated heroes whose slots are not `(0, 1, 2)` (`Catherine` `1 / 2 / 3`, `Gwen` `1 / 2 / 3`, `Lyra` `0 / 2 / 3`, `SAW` `1 / 2 / 3`).
