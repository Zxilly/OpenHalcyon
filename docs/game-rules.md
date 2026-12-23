# Adding game rules

Start with one recorded interaction and one condition that changes its
outcome. Decide who owns the state, when the rule runs and what another
player may see. The [domain terms](../CONTEXT.md) distinguish a contact,
an impact and its receipt.

| I want to add | Start here | Check against |
| --- | --- | --- |
| A cast, a recast or a bot order | [Cast planning](game-rules.md#casting-rules-and-evidence) | A legal request and the same request after its target, mark or window expires |
| A dash, a moving area or an attached effect | [Motion and clocks](#motion-and-clocks) | First and last contact, interruption and refresh |
| A defense, a proc or a heal | [Contact resolution](#contact-resolution) and [equipment](game-rules.md#verifying-equipment-and-recovery) | Rejection, absorption, overkill and a nested hit |
| A death replacement, kill or tower reward | [Defeats](#who-settles-a-death) and [rewards](game-rules.md#verifying-rewards-and-match-results) | Actual finisher, credit, eligibility and one payout |
| A grant, interruption or animation | [Lifetimes](#lifetimes-and-control) and [delivery](#what-each-viewer-receives) | Two connections, a spectator, a hidden participant and a restored scene |

## Decisions and ownership

Keep the single-threaded fixed schedule within a room. An earlier actor can
change the next actor's choice in the same tick. A synchronous child hit can
change whether the next action is legal. A global event queue or a second
interpreter for these rules would have to reproduce both orderings.

Use Rust enums for closed choices, data tables for quantities, and functions for
interactions. Use the existing ability and item catalogs to select the owner.
The cost of dispatch should depend on the active effect or equipment. Avoid
scanning the roster, all previous messages or the file tree during a match.

| Decision | Owner | Boundary |
| --- | --- | --- |
| Ranks, curves, constants, fallbacks | `GameData`, `WorldRules::load`, `AbilityBook` | Immutable, shared between rooms |
| Mode, variant, target, cost, cooldown and release | `sim::combat` and the active kit | Prepare a cast, check again on release where required |
| Movement, flight, persistent effects and pulses | `sim` fixed tick and spell families | Store identity and future state on the room |
| Protection, mitigation, damage, recovery and score | `sim::ecs::progression` and the affected owners | Resolve one contact synchronously, including child contacts |
| Animation, impact type, ordering and instance lifetime | `game` presentation rules | Project ordered facts into the viewer's frame |
| Slot allocation, visibility, connection generation and send | `game` view and transport | Check the actual recipient, including observers |
| Opcode, field width, encoding | `protocol` | Serialize the named contract at the boundary |

Room layout can change after rules load. Resolve mode choices against the room.
Keep the static rules independent of a player's slot, connection or client
build. A client-specific spelling belongs to its protocol adapter.

## Before implementing a rule

1. Identify a reference interaction, its mode, command, known inputs and a
   counterexample. Record which values are observed, derived or approximate.
   Start from the smallest independent sample that distinguishes the behaviors.
2. Select the existing owner. Prefer an ability primitive or an existing item
   operation. Introduce a callback for a distinct interaction and a new phase
   only when an existing phase cannot express the required ordering.
3. Decide what to capture at acceptance, launch and contact. A cost can be
   prepaid even if the later target dies. A launched projectile can retain its
   source while the secondary launch point moves. Store only values that must
   survive to another tick. Check a delayed target's identity and eligibility
   before each use.
4. For repeated work specify first due tick, interval, end boundary, refresh and
   last partial payment. Separate the clock from target selection. A moving
   area resamples candidates at each pulse. Freeze the attack values for that
   pulse when a hit on the first target must leave the second unchanged.
5. Settle each contact exactly once. Preserve the event prefix used by earlier
   contacts and same-tick rewards. Give a child contact its own position.
   Distinguish a protection rejection, full absorption, overkill, replacement
   of a lethal hit and ordinary death. Grant rewards only for an actual defeat.
6. Publish typed simulation facts. Keep packet numbers, client slots and
   network I/O out of simulation rules. A projection may suppress a hidden
   source or the entire message. A viewer never learns a hidden actor's state
   from a different viewer's slot table.
7. Preserve ordering through declaration, motion, startup/launch, impact and
   cleanup. Associate follow-ups with the causal event or projectile identity.
   Decide whether live, rejoin and seek need a marker and how much time remains
   at the snapshot boundary. A position in an event list is local to that tick.

## Cast selection

The game adapter translates a selector and an input into a command.
Use [`Room::preview_cast`](../crates/sim/src/combat/casting.rs) for a
read-only test. `CastPreview` gives the resolved target, rank, release
tick, cost, `DebitAt`, cooldown in seconds and ticks, and `CooldownAt`.
The bot can compare candidate orders without changing the room. The
actual command must still pass admission. Check a pending windup again
at release according to its target and stage policy.

For a new kit, put the checks that can reject a cast in
[admission](../crates/sim/src/heroes/engine/context/admission.rs). Perform
irreversible work after those checks. The
[reservation](../crates/sim/src/heroes/engine/context/commit.rs) knows
about costs, charges, cooldowns and its own event suffix. It cannot undo
a previous contact or a debit at cast start. Store the original aim when a
play, the end of a ray and the point of impact can all differ.

## Motion and clocks

| Behavior | Primitive | Decision at the call site |
| --- | --- | --- |
| Fixed destination | [`Travel`](../crates/sim/src/heroes/engine/flight.rs) | `dash` for a speed and minimum delay, `timed` for a fixed duration, `arc` for a jump with a final partial step |
| Tick-driven spell with a scene actor | [`TimedSpell`](../crates/sim/src/combat/persistent_spells.rs) | Expiry before the step, order relative to projectiles and the return value of `advance` |
| Repeated damage or healing attached to an actor | [`Repeating`](../crates/sim/src/heroes/engine/over_time.rs) | Amount per interval, tail, refresh key and optional splash |
| Summoned actor with health and targeting | [`summon::Spec`](../crates/sim/src/heroes/engine/summon.rs) | Species, group limit or replacement, initial formation, lifetime and stats |

Use `Travel::launch_with` when contact at launch must precede the first
sweep. The same endpoints drive the movement message and landing.
For a timed dash, `Position::timed_step` samples the planar path. The
[view](../crates/game/src/replication/mirror.rs) also keeps the transmitted
speed, which can include elevation. A correction at either exact position
preserves the flight. A different point supersedes it. A replay may restore
a route only if the viewer received the matching launch.

For a persistent field, use the entity handle passed to `advance`. A
callback can retire or replace an effect before its last events reach the
view. A caster ID alone cannot distinguish those two effects.

### Example of refreshing a burn

[`Skaarf::burn`](../crates/sim/src/heroes/kits/skaarf.rs) computes a
half-second amount once and attaches it to the victim.

```rust
Repeating::damage(AbilitySlot::A, dps * 0.5, burn, Tail::FullOnly)
    .every(BURN_PERIOD)
    .refresh_or_attach(ctx, target, BURN_DURATION);
```

The first pulse is one interval after application. A direct hit has its
own contact. Reapplying to the same target with the same caster, slot and
effect keeps the original amount and phase. Use `attach` for independent
series. At 20 Hz a four-second burn pays on ticks 10 through 80 in steps
of ten. A refresh at tick 13 moves the deadline to 93 and leaves the next
pulse at 20. The last full pulse is then 90.

[`Periodic`](../crates/sim/src/periodic.rs) also supports
`Tail::BeforeExpiry` for an exclusive deadline and `Tail::Prorate` for
a last partial interval. Recheck the target between occurrences when
catching up. A field with a spendable budget, such as
[Imperial Sigil](native-abilities.md#lyra-a-imperial-sigil), uses its
balance to decide when to stop. Rounding a small positive balance into
zero ticks would drop the last sample.

## Contact resolution

Use the normal attack or spell entry point. The
[damage pipeline](../crates/sim/src/ecs/progression/damage.rs) creates a
separate `ImpactSpan` for each attempt, including a response that strikes
the same actor again. Resolve child contacts before the next subscriber
reads live state.

| When the rule can run | Input | What it can assume |
| --- | --- | --- |
| Admitted contact before protection | `Contact` | Source, target, school, origin, effect and offered amount are known. A shield may still prevent the hit. |
| After protection | `Contact` | The chosen sight and control trigger can run even when the defender loses no HP. Protected structures have their own response. |
| Measured impact | `Receipt` | The sampled presentation, shield absorption, uncapped damage, HP loss and HP after this component can be read independently. |
| Item and kit responses | `Contact` or `Receipt` | Check which phase runs for a blocked contact. A displayed shield hit can still have zero HP loss. |
| Confirmed defeat | `Defeat` | Death replacement has declined. Use captured ownership and credit for payout. |

Register a handler in the appropriate ordered slice in
[reactions](../crates/sim/src/ecs/progression/reactions.rs) or the
[item owner](../crates/sim/src/items/hits.rs). `Rule<P>` constrains the
facts available to the handler. `Rule::Hero` selects a kit, `AnyHero`
selects a shared rule, and `Item` selects equipment. `FirstItem` selects
the first equipped member in declared priority order. A cooling upgrade
can therefore suppress its component in either inventory order. The
caller chooses which participant receives the callback.

For a new effect, decide separately which responses it may
[trigger](../crates/sim/src/ecs/progression/impact.rs) and when it
[changes sight](../crates/sim/src/ecs/events/impact.rs).
`ImpactTrigger::Contact` opens a scope even on absorption. `Health`
ties the cue to an impact. `Marker` owns a separate sight deadline.
Keep the direction in `ImpactSight`. For example, an ARAL Varya storm
can mark a victim without revealing Varya to that victim.

[`ImpactSpan`](../crates/sim/src/ecs/progression/span.rs) gives handlers
positions relative to their own hit. Use `before` for a prefix such as a
cooldown, `target_feedback` immediately after damage and `after` for the
remaining adjacent responses. `tail` lets synchronous work append events
while retaining the prefix needed by score and bounty rules. When a kit
needs an immediate reward, `into_callback` preserves its position after
the victim's feedback. Searching backward for an equal source, victim
and amount can select an unrelated child hit.

### Who settles a death

An ordinary contact settles immediately. [`Lethal::from_hit`](../crates/sim/src/ecs/progression/defeat.rs)
can hand the outcome to Alpha's reboot. Only a confirmed defeat enters
the [reward calculation](../crates/sim/src/ecs/progression/reward.rs).
An attacker can receive credit for a child hit that killed a survivor of
the parent hit. The parent must leave the child's payout intact.

For an ARAL lane strike with guaranteed components, declare their order
in [`Components`](../crates/sim/src/ecs/progression/strike.rs). A
`CommittedStrike` holds the first lethal receipt so a paired component
can finish without spending more HP. Use `committed_group` for a sweep.
Pass its `PendingDefeats` to the action and call `finish` once, after any
projectile stop. The zero-HP exception is local to those reserved
components. A separate attack still needs a living target.

## Lifetimes and control

The [buff ledger](../crates/sim/src/ecs/buffs.rs) tracks one slot, a slot
whose source must match, or independent instances. Choose identity and
application policy separately. A new slow owner can require a removal
and a fresh declaration even when its duration is unchanged.

[`Control`](../crates/sim/src/combat/status.rs) owns the effective lock.
The [stun transition](../crates/sim/src/ecs/control.rs) interrupts a cast
or channel only when the lock begins. Independent ARAL grants have their
own deadlines. A second grant can extend the lock with a marker alone.
The [wire timer](../crates/game/src/abilities/hero_wire/buff_clock.rs)
retains both the simulation deadline and the duration last advertised.
If the advertised timer expired, a new grant is required before a delta
can address it. `GrantAt` places the opening at contact, shield or status
processing. A snapshot uses the remaining simulation time.

### Basic attacks as attempts and payloads

A basic attack has three separate facts. `WeaponPlay` selects a closed
variant at the play event. `Payload` carries only the values that must
survive a windup. `Attempt` records the one interruptible action currently
owned by the actor. The projectile becomes independent when the muzzle
fires.

Use this sequence when adding a basic-attack rule.

1. Read the actor, target, mode and attack-speed sample once at play.
2. Reserve a projectile identity and any secondary target before mutating
   the actor's status. Keep a grant instance with the attempt.
3. Publish the hero-specific event from the selected `WeaponPlay`, then
   convert it to a `Payload`. Do not rediscover the variant by scanning
   later events.
4. On every windup step, compare the stored `Attempt` identity. An order,
   entering control, death or cast replaces the attempt immediately.
   A one-tick control must still cancel it after the control expires.
5. At the muzzle, retire the attempt and transfer the payload to a flight.
   The flight checks its own target and emits its own end event. A committed
   ordinary weapon may show the muzzle after its target dies, while an
   unlaunched secondary is canceled independently.

The same state boundary is used by ordinary weapons, Ringo's split and
Double Down, and Ylva's charge. A new hero should add a `WeaponPlay` variant
or a kit-owned payload when its ordering differs. It should not add another
scan of the event list or another boolean to the room tick. Test the four
target-lifetime combinations, order replacement, a one-tick control, source
death, surrender and a reconnect before adding a presentation exception.

### Adding an active item

Map the shop item to a behavior in
[`BasicItem::activation`](../crates/sim/src/items/actives.rs). Reuse an
existing behavior when its target, timing and consumption rules fit.
The command handler and the bot's [combat scoring](../crates/sim/src/ai/utility.rs)
match that choice exhaustively. A vision item, for example, has an
activation even though its bot decision belongs to a separate vision pass.
Check the cooldown, silence, actor and target when attempting the action.
The [interruption](../crates/game/src/modes/aral/stun.rs) still includes
the held action on cooldown.

One physical handle can represent multiple consumable units. The
[simulation inventory](../crates/sim/src/items/aral_inventory.rs) owns
the count. The [receiver](../crates/protocol/src/packets/combat/inventory.rs)
and the [independent audit](../scripts/protocol_inventory.py) reconstruct
it from their own streams. Test an additional unit, partial and final use,
a sale, a slot swap, and a new connection between uses. See the
[controller samples](aral-ability-overrides.md#controller-evidence-from-all-seven-streams)
for the distinction between observed and inferred item cancellations.

## What each viewer receives

The [room tick](../crates/game/src/room/tick.rs) has three points at
which a presentation rule can run. Choose the earliest one that has
all its inputs.

| Stage | Available facts | Example |
| --- | --- | --- |
| [`Plan::prepare`](../crates/game/src/abilities/hero_wire/contacts.rs) | The original ordered events for one tick | Attach a reveal before the corresponding hit, or prepare a movement change |
| [`prepare_aral`](../crates/game/src/abilities/hero_wire/mod.rs) | The same plan plus the seat frames with actual impact deliveries | Allocate Lance's contact IDs once and resolve the charge that a stun interrupted |
| [`route_aral`](../crates/game/src/abilities/hero_wire/mod.rs) and per-view completion | The connection's declarations, routes, grants and pending cleanup | Anchor the stun to the point that viewer saw and cancel that controller's actions once |

An [`ObserverFrame`](../crates/game/src/transport/observer.rs) captures
ordinary events and the offsets of per-view actions before the seat pass
consumes shared state. The room then synchronizes seats and builds one
`AralFrame` against that plan. Live observers borrow it before seat
delivery consumes it. Adding a second spectator must leave every shared
instance ID and every seat's output unchanged. The captures supply one
player stream per match. Spectators, simultaneous seats and reconnects
are separate host regression cases.

1. Attach actions through `At` at the current event. A replacement
   suppresses its ordinary projection. Prefixes and suffixes retain
   their original event indices even when a whole group moves.
   [`motion::Change`](../crates/game/src/replication/motion.rs) leaves
   the event in the timeline. Seats process it during movement and
   observers at its original position. Both use their own route.
2. [`Audience`](../crates/game/src/abilities/hero_wire/contacts/access.rs)
   checks declarations, the viewer's team and any intermediate actor or
   field slot. A `Witness` can authorize an otherwise hidden lethal impact
   only with the matching contact, sight grant, receipt, close and defeat.
   A detached field may retain the declared owner without restoring the
   owner's position. A replacement actor in the same slot fails the check.
3. A [projectile](../crates/game/src/abilities/hero_wire/projectile.rs)
   has a simulation ID, source, wire ID and end policy. A shared shot keeps
   its recipients. A [point shot](../crates/game/src/abilities/hero_wire/point_flights.rs)
   stores a launch witness in each receiving view. Disconnecting invalidates
   that witness. `take_when` checks the ID, source and which pass owns
   the stop before removing anything. A point shot cannot consume a
   shared flight. A comet waiting for its final trail cannot end in
   the early contact pass. Misses and cancellations still retire the
   flight once its owner handles the end.
4. For work that depends on the actual delivery, opt the effect into
   [`Delivered`](../crates/game/src/replication/impact.rs). Its offsets
   identify the start, sight insertion point and impact in that seat's
   frame. Consume them within the tick. For a stun, complete the exact
   grant with that view's correction, canceled selectors and charge cleanup.
5. [`Settlements`](../crates/game/src/abilities/hero_wire/contacts/order.rs)
   can delay a complete death and reward group until the field that
   sampled this victim pays. The simulation finishes its synchronous
   callbacks in the original order. The sample, lethal contact and
   closed reward group must belong to one life. A new spawn or respawn
   breaks that link. Incomplete or overlapping settlements keep their
   original order.
6. Rebuild live instances after declarations on rejoin. A replay
   [keyframe](../crates/game/src/transport/recording/keyframe.rs) describes
   the checkpoint boundary. Apply the following deltas once. Test a reused
   slot, a new connection on the same seat and a recipient that missed the
   original grant.

## Validation

- Use `Room::command` and `Room::step` with a fixed seed. Check rejection,
  preview purity, successful release and interruption. Compare the ordered
  events as well as the state digest. Include delayed effects, future deadlines
  and pending state in deterministic state. Keep static code out of snapshots.
- Exercise the rule enabled and disabled, including a different mode or build.
  Verify rank and talent effects through outcomes. A catalog audit alone can
  verify coverage of declarations but cannot establish the behavior.
- Include two contacts with the same source and target in a tick. Test full
  shields, fatal hits, previously invisible actors and reuse of an expired slot.
  For a deadline, test immediately before, exactly at and immediately after it.
- Check raw independent packet fixtures for fields, widths and ordering. Run
  controlled seats and observers separately. Restore a keyframe and consume
  its deltas once. Confirm the effect ends at the same tick as in live play.
- Run formatting, locked workspace Clippy and all-target tests, and the replay
  checks in [seeded gameplay QA](seeded-gameplay-qa.md). A matching packet
  sample only covers its observed inputs. Report physical-client checks,
  independent captures and synthetic regression tests separately.

Useful first checks for a change to contact resolution or a field are

```sh
cargo test --locked -p halcyon-sim --lib ecs::progression
cargo test --locked -p halcyon-game --lib hero_wire::contacts
cargo test --locked -p halcyon-game --lib aral_input_tests::fields
```

For a parity review keep the original recording, local deterministic run
and real-client session separate. A one-sided observation may result from
different choices or visibility. Narrow it to a shared input and a
counterexample before changing behavior or a validator.

---

## Casting rules and evidence


Start with [Adding game rules](game-rules.md). A player request, an assisted
tap and a bot order can all produce the same simulation command. A client
button, a simulation slot and the action that plays on screen can have
different identities.

### Where to add a cast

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

### Clocks and cancellation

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

### Recorded point and stage coverage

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

### Worked example, Rona's Foesplitter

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

### Committed strikes and last hits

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

### Varya's strike markers and Travel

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

### Buckshot and Aces High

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

---

## Verifying equipment and recovery


Start with the actor, the item or effect instance, and the moment the
component lands. A single basic attack can generate several damage and
healing records. A green number can appear at full health. Comparing
only final HP misses both cases.

The ARAL references below use zero-based packet numbers in original
games 00, 01, 02, 04, 06, 07 and 08. Each game records one receiver.
Tests that reconstruct a fight in a fresh room isolate the stated
conditions. Reconnects and other players' views are local checks unless
an original trace covers that view.

### Identify the modifier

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

### Follow one hit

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

#### Core Charge and Core Overclock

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

#### Prime Directive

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

#### Capacity and barriers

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

### Reconstruct the shield and blast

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

### Item Travel in ARAL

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

### Run the checks

Run from the repository root with Cargo Nextest. The simulation cases
exercise the health ledger and timers. The game cases compare emitted
records, including the original declaration and instance references.

```sh
cargo nextest run --locked -p halcyon-sim --lib -E 'test(/items::vamp|aral_vamp|aral_book|aral_shield|attack_form|twirling|termination_protocol|warmail|infusion/)'
cargo nextest run --locked -p halcyon-game --lib -E 'test(/fields::alpha|fields::ardan_vanguard|fields::ringo|bonesaw|infusion|archived_inventory|vamp|very_easy_solo_rise_adds/)'
```

---

## Verifying rewards and match results


Follow a defeat from the first actor declaration through the last report.
Keep the finishing actor, the hero credited for the kill, the reward
recipients and the team that lost a structure separate. They can differ
on the same tick.

### Evidence and limits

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

### Trace one tower loss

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

### Reconcile the scoreboard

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

### Check all six hosted views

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

### Interaction rates and unresolved statistics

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

The Solo recording argues further against one-second spacing. Actors 1515,
1517, 1518, 1519 and 1521 never die there. Their rates agree on a single
match clock of 130.1 seconds, which implies 43, 43, 34, 65 and 53
interactions. The rule counts 42, 41, 34, 58 and 47. That clock is about
0.9 seconds longer than the arrival time from `03EF` to `048D`.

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

### Run focused checks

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
