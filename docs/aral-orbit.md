# ARAL bounce and orbit actions

The nine complete TCP recordings contain 25 server records each of `0x0402`, `0x0406` and `0x0407`. The orbit and cancel records all came from one ARAL match on the Lorelai player's stream. The role names have independent native action-class evidence. [Action-class study](https://github.com/TurnaboutHero/vainglory-replay-decoder/blob/f4743be743564e3aadef1566499fe25d9d0f9ffc/vg/docs/vg-binary-event-candidates-2026-09-09-details.md)

| Orbiting actor (+0) | Center actor (+12) | Starts and matching cancels | Elapsed seconds in stream |
|---|---|---:|---:|
| Lyra_Bulwark (272) | Lyra (269) | 17 | 7.826–8.125 |
| Idris (273) | Alpha, Lyra or Lance | 4, 3 and 1 | 0.524–1.192 |

Every orbit start had zero words at +4 and +8. For all 17 Bulwarks, the X/Z words at +20/+28 matched the actor's most recent declaration or position exactly. The float bits at +16 were `0x3e3270a0` for every Bulwark and zero for every Idris. The typed orbit reader and encoder reproduce all 25 starts and 25 cancels byte for byte, including the two unknown start words, coordinate bits and six alignment bytes. All 25 cancels referenced the same actor as their start, each once. Only three final XYZ tuples at +4..+15 repeated the start XYZ. These timings are differences between recorded stream timestamps.

Idris orbits the selected host after the blink delay. The eight
[original attachments](../crates/game/src/modes/aral/fixtures/idris_shimmer.tsv)
include four friendly and four hostile hosts. A 040D tracked projectile
(126) precedes 0406. The 831 window lasts 3 seconds for an ally or
1.4 for an enemy. After 0.2 seconds the 835 button accepts a directed
leap. An explicit selector 5 or timeout ends the orbit, starts the C
cooldown and releases protection. A hostile latch deals one true damage,
with crystal pulses during the window and at detachment. A friendly latch
can trigger the Shimmer Heal talent. The weapon sweep starts at the last
host position after another 0.2 seconds. The tests compare the eight
controls and both leap distances, plus reconnect and seek during the orbit.
The 0.4-second pulse spacing is an estimate from packet timing.

Lyra’s level-ten Mobile Bulwark has its own hosted lifecycle below.

For bounce, the first word names the affected actor. The 25 records affected 8 Reim, 4 Ylva, 3 Ringo, 3 ranged minions, 2 lead minions, 2 tank minions, 1 Inara, 1 Lance and 1 Amael. The float at +4 was 10 in 23 records and 6 in two. The third word varied, the fourth was always 1 and all six padding bytes were zero. In 24 of 25 cases `0x0403` for that same actor preceded the bounce within 122 ms and 60 records. In 15 cases an Amael-origin application of definition 62 to that actor also fell in the window. The displacement frame carries no source actor. A nearby release alone cannot assign every bounce to one skill. Two target releases identify the ordinary Amael Super Kick described below. The remaining bounces have no general attribution.

## Actor-anchored zones

All 22 ARAL `0421` records name a fresh zone in the first word. The next two words refer to declared actors. Seventeen pairs are Lyra (269) and her Bulwark (272). The other five are Ardan (257) and his arena (377). The first three parameter words follow at offsets 12, 16 and 20. Interpreted as floats, the first is 5.5 for Bulwark and 7 for the arena, the second is −1 for both and the third varies. The flag is 1 and all five alignment bytes are zero. The codec preserves all parameter bits and returns the original suffix.

Each zone has exactly one subsequent `0423` naming its ID, with two zero alignment bytes. Bulwark lifetimes range from about 7.8 to 8.1 seconds. Four arenas persist for about six seconds and one for 2.4 seconds. The capture reader verifies all 44 records by rebuilding them from the typed representation. The level-ten Mobile Bulwark talent extends both the ordinary three-second field and its actor to eight seconds. [Wire codec](../crates/protocol/src/packets/combat/zones_orbits.rs)


All 17 observed Lyra no-target releases with selector 2 preceded a distinct Bulwark declaration by 0.193–0.367 seconds. The opening order was always actor declaration (03F2), orbit (0406), zone (0421). All 17 endings sent 0407 followed by 0423 at the same timestamp. The initial orbit X/Z equaled Lyra's last 042E position in every case. Ten zone orientations at +20 agreed with her last distinct movement direction to within 0.0001 radians. The other seven differed by 0.029–1.552 radians. The final orbit coordinates and the zone orientation during those unobserved turns still lack a reproducible source. All these releases came from one remote witness. The recorded presentation lifetime does not determine the damage or slow duration.

All 17 Bulwarks used Y bits `0x3d192e1f` at orbit start and `0x3f86630b` at cancel. Comparing cancel X/Z against every `042E` position for the center Lyra found 12 matches within 0.00001 world units. The closest matching sample could be up to 807 ms from cancel. The five remaining cancels were 0.418 to 0.932 world units from the nearest recorded center position within 350 ms. Three fell along a nearby movement segment or its extension. No common rule reproduced all endpoints.

For the zone angle at `0421` +20, compare the shortest angular difference to `atan2(delta_z, delta_x)` from Lyra's consecutive distinct `042E` positions. The last preceding direction matched 10 of 17 within 0.0001 radians. The next observed direction within 500 ms matched none. Taking the direction from the last preceding position to a `03F8` waypoint for Lyra's registered slot within 500 ms on either side matched one of 17. The release-facing source remains unverified.

The separate named Mobile Bulwark talent explicitly causes the field to move with Lyra and adds 1.4 seconds at level one plus 0.4 per subsequent level. Level ten therefore yields exactly eight seconds including the ordinary three seconds. That agrees with the recordings. Lyra's sole 0481 equipped selector 1 at level ten. Together with the hero-specific movement and duration, this supports that one selector/level combination. The host enables the named talent when the home grants that level. Other selector/level combinations retain their numeric meaning. The untalented field stays at its cast location.

The 17 releases observed by an opposing Lorelai have no target (ffffffff)
and selector 2. The host accepts the corresponding 0411 self request and
sends one 0415, 042E and 61 to the caster, declared visible witnesses
and full observers. The original capture does not include Lyra's input.

## Hosted Mobile Bulwark

The tests replay the recorded 17 releases, positions, directions, ranks
and end points in `lyra_bulwark.tsv`. The 272 child inherits Lyra's
skin. Its forward vector gives the 0421 angle via atan2(Z,X). The
simulation uses the last movement heading, with a team-facing fallback.
The control sets each measured heading and uses extra HP to isolate the
orbit from turret fire after swapping teams.

An authorized Mobile Bulwark starts five ticks after release, within the
original 0.193–0.367 seconds. Its duration includes the named talent
bonus. The 03F2, 66, 709, 0406, 042E and 0421 refer to one child and
one zone. The observed gap between their IDs ranges from 3 to 10.
The server uses its shared child slots (200–250). A late witness or
reconnecting player receives those same handles at the current position.
At expiry the visible audience receives 0407, 0423 and 040B. A witness
who lost sight gets only the latter two. A player who never saw the
anchor gets no cleanup. In #55185–55226 the formed wall remains active
at the last caster position after death until the scheduled expiration.

On formation the long slow (710) precedes immunity (711) and damage.
A wall contact refreshes a separate 0.2-second slow at 10 Hz. The
2.5-second immunity gates damage independently. Turret 2007 receives
three hits and 45 short grants in #14641–15990. The half-width of one
unit around radius 5.5 is inferred from contact at distances 5.12 and
6.20 with a gap at 4.31. The short portal lock (704) appears only
after C is learned (#21826–21829) and is independent of the longer
cooldown after a portal transit. These measurements come from the
level-ten talent. Other mobile levels use the same protocol with their
own duration. The base field stays at the cast position.

The [ARAL 00 contacts](../crates/game/src/modes/aral/fixtures/lyra_bulwark.tsv)
cover all three target classes. The original stream has 104 applications
of 711. All 39 hero contacts include reciprocal 62s, even the three
without a health change. At #23716–20 the target loses Travel between
711 and those two grants. At #53397–53402 the shroud also starts its
cooldown and grants 342 before both 62s. At #73692–96 the target has
left the platform while [121 still protects it](aral-respawn.md#platform-protection-and-speed).
The order is 711, Travel, both 62s and the cancellation of the first
253 from #73213. There is no health change. All six turret hits have
just one 62, from Lyra to the turret. The other 59 contacts have none.

The six multi-target openings keep the same target order for long 710s
and interior 711s. All three mixed groups visit minions before heroes
(#6536, #10708 and #66308). The host keeps simulation order within each
class. The recordings do not determine the order among minions.
The [field sampler](../crates/sim/src/heroes/native/bulwark.rs)
finishes the inner hits, forms the mobile anchor, handles any extra hits
on the outer edge, then sends the short 710s and 704s. At #92234–48
two minions still receive these grants after their lethal hits.
Their deaths follow at #92276 and #92289. The
[room tests](../crates/game/src/abilities/aral_input_tests/fields/bulwark.rs)
also check a late witness and a replacement connection. A replacement
restores one current orbit with the same actor and zone IDs.

## Amael's Super Punch and Lawn Mower

The two ARAL recordings contain 15 Super Punch launches (tracked operand
214) and 13 Lawn Mower launches (213). The sample numbers below refer to
[the dash records](../crates/game/src/modes/aral/fixtures/dash_projectiles.tsv)
and [the contact records](../crates/game/src/modes/aral/fixtures/amael.tsv).
The local tests remap the controlled actor to seat zero. They submit the
client command before comparing emitted records with the server samples.

* A opens charge control 1363 and windup 1364. Full charge replaces the
  windup with 1365. The second action starts cooldown before the tracked
  launch. In game 02 #9391–9406 a stun interrupts charge. After the stun
  anchor, the host cancels both charge instances and starts A's 12-second
  cooldown before cancelling selectors 0 through 10. Game 01 #6306–6324
  shows the same interruption of Ylva's Charge Shot with a 7.5-second
  cooldown and selectors 0 through 13.
* B begins with a two-unit backstep. Its second slide starts from the
  corrected position. The forward phase of each ability emits a 52 marker,
  a tracked fire, a slide and an origin correction. In ten A launches a
  new move order takes over at about 200 ms. The correction anchors the
  new walk and the eventual projectile end follows the caster.
* An intersecting enemy hero can advance the meter at launch. Game 01
  #31356 and #35105 later hit a moving enemy without adding a stack.
  The second stack grants 1366, adds 30 weapon power and grants 1372.
  The damage bonus lasts six seconds. Readiness can survive its expiry.
  A reconnect retains the current stacks, active bonus and readiness.
  A respawn clears a partial meter after the respawn record.
* Game 01 #19603–19643 shows the empowered activation stunning four
  minions and one hero. Only two of those minions and the hero take
  damage. Game 02 #6557–6627 shows three consecutive contacts about
  100 ms apart. Each displaced target receives its own slide, correction,
  bounce, correction and timed 34. Speed is 24 and the bounce operands
  are 10 and ten times the travel duration.

The exact collision boundary, the knock-away cone and the handling of
partially obstructed landing points remain estimates. The original
recordings constrain these parameters only for the sampled trajectories.

## Amael's ordinary Super Kick

Two ARAL records distinguish the ordinary targeted kick against Reim and
Ylva. In both, an opponent saw Amael's 0415 with selector 2, then the victim's
0402 with values 6, 5 and enabled 1 after 0.10–0.11 seconds. Definition 62
revealed the victim for 1.5 seconds and the following damage used family
74, fields 1/0. The preceding caster 0403 destinations were each 1.8 units
short of the selected hero. Distance from Amael's correction to that
destination divided by the transmitted speed gives 0.30 seconds in both.
Both caster displacements used height bits 3d192e1f and dash flag zero.
The release interrupts a walk with 03FB. The target play, origin
correction and caster reveals 61 and 66 precede the slide and its anchor.
The victim receives a bounce and correction, then two directed reveals
and the hit. The meter advances after damage.

The hosted ordinary branch checks a living visible enemy hero within
seven units and a clear route to the lunge destination. The caster advances
for six simulation ticks and hits on tick two. The victim's pending
action is interrupted and the reveal lasts 30 ticks. Base and crystal
damage use shield mitigation. At rank one the two recorded damage values
are 226.0262 against level-five Ylva and 206.2437 against level-eight Reim.
Both match a raw value of 300. The separate bonus-weapon component
uses the ability data and still lacks an ordinary-kick sample with
bonus weapon power. Ranked costs are 80/95/110 and cooldowns are 80/65/50
seconds. The bounce operands do not establish a five-second stun.
A rooted or stunned target can instead trigger Elbow Drop.

The hosted controller uses the build's targeted cast request with selector
2 and ultimate learn index 2. Two remote perspectives include Amael's
043A operand 2 and the targeted release; neither perspective controlled
Amael. Tests cover the originating hosted request, registered target and
release confirmation. Captured owner-side request or reply timing remains
unverified.

## Amael's Elbow Drop

Across all ten MITM match archives, only two matches include Amael
(template 925 via `0x03F3`). One archive contains zero Amael selector-2
`0x0415` releases (all eight `0x0402` bounces have height 10 from Amael
`0x0416` selector-3 punches or Inara `0x0416` dashes). In the other
archive, 15 of 17 `0x0402` bounces have height 10 following Amael
`0x0416` selector-3 punches, and only the two single-target selector-2
`0x0415` releases against Ylva and Reim produce `0x0402` height 6,
duration 5. Neither target was stunned or rooted, and zero Elbow Drop
executions appear anywhere in the capture corpus.

Supplemental combat data (`Ability__Amael__C`) supplies the second damage
block `AoEDamage` (`header_u32 = 2853935461`, FNV-1a of `"AoEDamage"`,
ranks 400/525/650, `1.8` CP ratio, `1.5` WP ratio) alongside shared cast
range 7.0, height 0.8, ranked energy cost 80/95/110 and cooldown 80/65/50
seconds, while defining no AoE radius or knock-up duration variable.

The hosted cast gate accepts living, visible enemy heroes within 7.0
units on a clear route even when stunned (`stun_until > tick`) or rooted
(`root_until > tick`), while still rejecting non-stunned/non-rooted
movement-impairment-immune targets. At cast release, a stunned or rooted
primary target selects `KickKind::ElbowDrop` (otherwise `KickKind::SuperKick`)
with the same 1.8-unit lunge and tick-2 impact. On Elbow Drop impact, the
simulation gathers all living enemy heroes and minions (`Kind::Hero` or
`Kind::Minion`) within `ELBOW_DROP_RADIUS` of the primary target's
impact position in ascending `entity.id` order, reveals each for 30
ticks, interrupts and applies `ELBOW_DROP_KNOCKUP_TICKS` stun to those
not blocking movement impairment, emits `Event::AmaelKick` with
`KickKind::ElbowDrop`, and deals armor-mitigated physical `AoEDamage`
(`DamageSchool::Weapon`, `ImpactEffect::AmaelKick`, wire `0x041E` family
74, fields 1/0). For native delivery, `0415` + optional `0403` release
goes to the owner, visible opposing team and visible observers, while each
victim's `0402` bounce + `043E` reveal (definition 62, 1.5 s) is gated
per-victim through `publish_visible(room, &[source, victim], &frames)` so
hidden or undeclared victims never leak. Amael bot selection prefers a
castable stunned or rooted visible enemy hero maximizing nearby living
enemy heroes/minions within `ELBOW_DROP_RADIUS` (breaking ties by
shortest distance, then lowest `entity.id`).

Unverified Elbow Drop wire and server parameters:

- AoE radius (`ELBOW_DROP_RADIUS = 4.5` world units placeholder; absent from `Ability__Amael__C` variables and captures).
- Knock-up stun duration (`ELBOW_DROP_KNOCKUP_TICKS = 20` ticks / 1.0 s at 20 Hz placeholder; unmeasured in captures).
- Elbow Drop `0x0402` bounce height and duration operands (reusing ordinary Super Kick `(6.0, 5.0)` until an Elbow Drop capture is observed).
- Any Elbow-Drop-specific `0x0419` PFX hash, knock-up `0x043E`/`0x043F` buff definition, or owner-side release differences.
