# Gwen Skedaddle

The native 147219 flyout protocol preserves all 25 selectors listed in the
supplied protocol specification, including selector 13 for CLEANSED. The codec
also preserves unknown selectors and decrypted transport padding.

Eight observed ARAL casts from an enemy Gwen viewpoint contained a targeted
ability-use notice with selector 2 and the no-target sentinel, the self buff
806, CLEANSED, and the active movement buff 813. Each observed Gwen had equipped
slot 0 at level 1. The subsequent cooldown setter identifies
`Ability__Gwen__A` and sets it to zero. The supplemental ability and talent
definitions identify the buffs as the active B effects and assign the A reset
to the rare Speed Loader talent. The separate Skedaddling talent has different
effects.

An authoritative learned B cast consumes energy, starts its own cooldown,
removes modeled movement impairments, grants half a second of immunity to those
impairments, and grants the configured movement speed for 2.2 seconds.
The A reset requires a named Speed Loader grant. In ARAL the reserved,
home-authorized level-one slot-zero equip can establish that grant for Gwen.
The active sequence is sent to enemies that can see the already declared
actor and to observers with its declaration. The enemy stream does not
establish what the caster or allies receive. The eight active plays contain
0415. They do not supply a separate 0411 request for Gwen B.

## Learning and travel in ARAL

The [ARAL 08 sample](../crates/game/src/modes/aral/fixtures/gwen.tsv)
declares permanent 812 at #757. The 0436 echo at #4685 carries button 1,
then 043A names Gwen and selector 2. The game cancels that exact 812,
grants permanent compact 811 and adds 0.2 on attribute 18, layer 1.
Two more increments at #4773 and #4850 complete the 0.6 bonus. Upgrading
at #10688 and #10691 leaves the active controller and its timing alone.
The [room tests](../crates/game/src/abilities/aral_input_tests/fields/gwen.rs)
use the echoed button as input. Both connected teams see the replacement.
A fresh scene declares only the current controller and carries the current
speed in 03F3. The recording contains no independent reconnect sample.

Item Travel (273) and Skedaddle (811) keep independent stacks. At
#7436–44 Skye removes 0.5 and 0.6 in that order. The tower at #23331–32
removes only 0.5. The pair at #26386–87 removes only the two recovered
steps on each controller, 1/3 and 0.4. The minion hits #10932–33 and
#11227–32 leave both intact. After #29978 both controllers recover all
three steps before respawn at #33208. No temporary 21 or further 811
declaration accompanies those changes.

The [simulation](../crates/sim/src/heroes/native/skedaddle.rs) advances
811 on the one-second cadence set by the first grant. Enemy hero HP damage
delays recovery for five seconds, including hits while the bonus is zero.
After Skye's last hit at #7734 a tower hits Gwen at #8366. Both bonuses
are already zero. The first 811 step at #9009 arrives 5.371 seconds after
Skye's hit. All three 811 steps precede the first 273 step at #9346,
5.634 seconds after the tower hit. The [timing test](../crates/sim/src/heroes/kits/gwen/tests.rs)
replays that separation at 20 Hz. Receive times cannot resolve the exact
tick at the five-second boundary or how a fully absorbed hit affects 811.
See [Buckshot and Aces High](rule-casting.md#buckshot-and-aces-high) for
the damage and projectile samples.
