# Adding game rules

Start with one recorded interaction and one condition that changes its
outcome. Decide who owns the state, when the rule runs and what another
player may see. The [domain terms](../CONTEXT.md) distinguish a contact,
an impact and its receipt.

| I want to add | Start here | Check against |
| --- | --- | --- |
| A cast, a recast or a bot order | [Cast planning](rule-casting.md) | A legal request and the same request after its target, mark or window expires |
| A dash, a moving area or an attached effect | [Motion and clocks](#motion-and-clocks) | First and last contact, interruption and refresh |
| A defense, a proc or a heal | [Contact resolution](#contact-resolution) and [equipment](rule-equipment.md) | Rejection, absorption, overkill and a nested hit |
| A death replacement, kill or tower reward | [Defeats](#who-settles-a-death) and [rewards](rule-rewards.md) | Actual finisher, credit, eligibility and one payout |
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
