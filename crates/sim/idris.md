# Idris on the hosted lane

The content-backed hero uses one stamina bar for all three abilities. A
costs 70 and B costs 30. C spends no stamina. The 2.2-second pause is
renewed by A, the B release, attachment and detachment. Normal recovery
adds 0.75 every tenth of a second even at full capacity and during death.
A hero hit by Chakram grants 10 immediately, even during a pause.

In [ARAL 00](../game/src/modes/aral/fixtures/idris_chakram.tsv)
#57725–34, Eve of Harvest adds 300 energy, 30 stamina capacity and 4
energy regeneration. The observed stamina increment becomes 1.02. The
10% capacity conversion and effective regeneration slope used for other
equipment are extrapolated from this purchase. The recordings do not
isolate the contribution of each individual item stat to recovery.

## Chakram

The two ARAL streams supply 38 releases (selector 3), 37 launches and
37 catches. The server checks the click, reserves the two release effects,
then waits six ticks. A stun during that interval can cancel the launch.
[Native projectile details](../../docs/native-projectiles.md#aral-idris-chakram)
cover the directed launch and catch fields. Buff 825 provides 0.6 attack
range for 1.2 seconds after a throw or movement ability. A refresh extends
the deadline without stacking the bonus. All 37 throws also set the attack
cooldown to 0.21 divided by current attack speed.

Chakram uses rank bases 60/110/160/210/260 plus 100% CP and 80% bonus
weapon power. Before mitigation a lane minion takes half damage. A tower
can take both hits (#43298 and #43391). The 91 impact markers include
42 hero hits. The item and ability descriptions also name miners and
mythic creatures as stamina sources. ARAL has no such targets.

The simulator uses a swept segment and one hit per target per leg. The
11-unit outbound leg and 1.1 collision width follow the local projectile
profile. Each undisturbed leg takes about 0.85 s in the model. Short aims
supply direction, and the return tracks the current caster. When contact
is suppressed during Shroudstep or Shimmer Strike, the model extends
the flight through the caster for another cycle. #47808 and #98844 have
unusually long flights, with three hits on Lyra in the latter. The exact
curve and turn point during these extensions are estimates. A caster
who dies after launch leaves a fixed catch position.

## Test worlds

A minimal world constructed without content or enabled hero kits still
has the earlier simplified weapon-damage and stamina rules for simulation
tests. The six-seat protocol regressions use a content-backed room. Run
the locked tests matching `chakram` and `shimmer` in `halcyon-game` and
`halcyon-sim` to exercise both the packet and gameplay boundaries.
