# ARAL ability overrides and related actions

Seven battlefield streams among nine complete archived connections contain the following actions. The counts below use complete server frames and resolve actor templates from that stream's own declarations.

| Action | Frames | Observed association |
|---|---:|---|
| `0414` | 48 | Twelve private blocks immediately precede target-selection messages. Kinetic has four blocks of selectors 8–10, Yates five of 13–15 and Idris three of 9–15. The six-byte bodies contain no actor ID. No block identifies a cancellation of the hosted Idris B, selector 3. |
| `0419` | 12 | All reference Reim. The transmitted key `e91e17d5` equals the FNV-1a hash of the Android string `Effect_Reim_B_AOE_Range`. A server simulation of Reim B would provide the trigger. |
| `041A` | 534 | Ringo accounts for 180 frames. Other override blocks belong to Lance, Hero016, Gwen, Caine and Glaive. |
| `041B` | 414 | Ringo accounts for 236 frames. The other clear blocks belong to Gwen, Caine and Glaive. |
| `0425` | 5 | One Idris view references four lane minions and Blackfeather. All five immediately follow `042E`. None has a client request within 300 ms, and the body identifies only one actor. The target-selection trigger remains unresolved. |
| `042F` | 3 | All identify a remote Alpha. None has a matching death, dead-state or respawn action for Alpha within four seconds. |
| `043C` | 1,351 | The final two body bytes are `00 00` in 1,149 frames and `00 01` in 202. The latter include references 2000 and 2001. |

## Hero stun cancellations

Run `python -B scripts/verify_aral_stun.py <first.jsonl> <second.jsonl> <third.jsonl>` on the decoded iOS previews for `ff8a37e1`, `8033dd36` and `b98d3255`. The [verifier](../scripts/verify_aral_stun.py) skips metadata, preserves server record indices and keeps each match's actors separate. The following counts cover these three previews only.

Of 58 hero-targeted `043E` applications of definition 22, 54 immediately precede a same-actor `042E`. The next record starts a contiguous `043C` block in 52 cases. Ylva and Amael each have one intervening `0445`, `0445`, `0428` sequence. The other four stuns came from Varya and immediately precede `041E` damage. They lack the correction and cancellation block. Alpha's separate `0, 3, 1` sequence follows Self Destruct and definition 61.

Across 12 target templates, 721 ability references cover every selector from zero through the largest [basic attack selector](../crates/data/src/basic_attacks.rs) for each target in order. The remaining 49 catalog templates have no matching sample. All ability references end in `00 00`. All 143 item references end in `00 01`. Four zero bytes of transport padding follow both forms. The constructed build-147219 item fixture uses `01 00`. The observed `0414` echoes never adjoin `043C`, leaving the meaning of the first byte unresolved.

For each block the item references exactly match the actor's `043D` grants still present after `044B` removals, restricted to templates independently seen in `044C` activations across the previews. These are Healing Flask (457), Vision Totem (526), Sprint Boots (477), Travel Boots (478), Halcyon Chargers (490), Crystal Infusion (494) and Flare (481). A stacked grant with instance `ffffffff` adds no cancellation. The observed instance IDs increase throughout each block. The samples cannot distinguish ascending IDs from inventory slot order or establish remaining stack counts.

The ARAL host emits the block on the first stun application for a visible
hero and keeps the current inventory slot order. A refresh of the same
instance updates the duration only for streams that saw the initial stun.
It skips the extra position correction during a forced move or when the
movement phase already supplied one. The four applications without a block
arrive about 0.6, 0.5, 1.3 and 0.1 seconds after a longer stun on the same
hero, estimated from fractional gold updates. The original records use
separate instances. The simulator tracks a single expiry per stunned hero.

## Hero-specific cancellations

The following paths have independent evidence in ARAL `ff8a37e1`. Their
short lists of `043C` references do not represent a full controller reset.

- Alpha's `0415/2` activation at server record 88291 precedes self effects
  61, 686 and 687. When the remaining barrier breaks, `0441` sets the
  original 686 instance's duration to zero. At record 88857, `0415/4`
  targets `ffffffff`, followed by 61 and cancellations 0, 3 and 1.
  This sample covers one detonation. The later slow, definition 688,
  still lacks a corresponding simulated transition.
- All seven charged Arc Recursion sequences use `0415/4`, the point
  plays 5 and 7, then point play 6. Varya's initial 969 and 973 share
  a start time. The dashes add distinct 968 and 969 instances.
  At the end the client receives cancellation of the original 969,
  the B cooldown, cancellation of 970 and 971, and `043C/3` for the
  queued spear. That last message does not count as a direct cast.
  The observed delay from the second dash to that group spans two or
  three income updates. The host currently uses the simulation's
  redash completion event. Early release and interruption need further
  reference traces.

## Idris attack target after a kill

Five server `0425` records occur in one of seven ARAL battlefield captures. For each record, take the preceding and following server `0415` from the authenticated Idris with selector 14 or 15. Match the previous attack target to the victim in `0430` and Idris to the killer. All five kills attributed to Idris in that stream appear below. Each `0425` actor word equals the next attack target.

| Time in stream (s) | New target | Kill to `0425` (ms) | `0425` to next attack (ms) | Next selector |
| ---: | --- | ---: | ---: | ---: |
| 195.267 | Lead minion | 97 | 314 | 14 |
| 217.669 | Tank minion | 100 | 315 | 14 |
| 218.793 | Ranged minion | 95 | 414 | 14 |
| 223.012 | Tank minion | 2507 | 2351 | 15 |
| 226.870 | Blackfeather | 97 | 298 | 15 |

The latest client `0424` before each record names a different actor. The lead minion had been requested 1.508 s earlier, followed by a request for another actor 0.908 s before the change. At the Blackfeather change, the last reported X/Z positions put an opposing tank minion 4.038 units from Idris and Blackfeather 5.538 units away, using spawn positions updated by `042E`. Position samples are asynchronous and one receiver observes only part of the battlefield. The five records establish ordering on the attacker's connection. Target priority and delivery to other seats remain unknown.

## Ringo Double Down

All 60 override blocks follow a death credited to Ringo. Each contains three `041A` actions on the killer with selectors 8, 9 and 10 replaced by selector 3. A definition-379 buff accompanies the blocks. Two more last hits while already primed produced no second block. All 59 matching clear blocks follow Ringo's selector-3 targeted `0415` within 215 ms. They clear selectors 3, 8, 9 and 10 in that order. The receiver saw 47 grants and 46 clears for allied Ringos, and 13 of each for enemy Ringos. The archive has no first-person Ringo stream.

The Android strings `Buff_Ringo_DoubleDown_CritNext` and `Ability__Ringo__CritAttack_DoubleDown` identify the perk and the attack. The ARAL simulation primes a living Ringo once on an enemy last hit. A canceled windup preserves it. The next released basic attack consumes it, including a shot at a structure. The guaranteed critical multiplier applies to the weapon component against heroes and minions. Eight consumed attacks targeted towers, but the structure damage multiplier is unresolved. Death resets the simulated perk.

The room emits the observed override and clear transitions to other registered, scene-ready ARAL players who see Ringo. The targeted release additionally requires sight and registration of the victim. The filtered frames are eligible for that recipient's recording. First-person override projection, dedicated observer projection and restoration of an already-active override at reconnect remain unverified. The authoritative combat result applies independently of presentation.

## Definition 379

The 60 grants follow 46 lane-minion deaths (24 tank, 13 lead, nine ranged), eight hero deaths, four tower deaths, one crystal death and one vision-object death. The archive also contains two further tank-minion deaths while an override was active. All 62 kills produced a self-applied definition-379 instance with binary16 duration bits `bc00` (−1) and six trailing zero bytes. Sixty applications immediately precede a new override triplet. Of those 60, 58 have an explicit `0445` addressed to the identical actor and instance immediately before the four clears. Of the other two, one actor died while primed and one match ended while primed.

The host emits the ordinary first application with a fresh world ID and cancels that specific instance when the empowered attack releases. Each receiving scene tracks which instance it received. A reconnect begins with an empty instance table. The two overlapping native applications have no matching observed instance cancellation. The host models a single primed attack and emits no additional instance while it is already primed. The observed death and end-of-match cases have no explicit cancellation generated by those events.

The build-147219 protocol specification, topic 4, identifies the two bytes of `0414` as selector and shared-group flag. The host accepts a single-ability cancellation from the originating ARAL gameplay connection for its own matching, still-pending native windup. A successful request drops the windup. The host privately echoes the accepted selector/flag (`0414`), then confirms the actor/selector cancellation (`043C`) in the same batch. This order is host policy. All 48 archived server `0414` frames have shared flag one and form 12 blocks immediately followed by `0424`. No block is adjacent to `043C`, and none of the three recording connections sent `0414`. Each stream establishes one receiver. Delivery to additional players or spectators is unknown. The seven streams contain no direct client request for Idris B cancellation. Group membership and public delivery for this single-windup case remain unverified.

For an ARAL human Idris, the host transfers an existing attack order after a killing basic hit on that same lane minion when there is exactly one living, visible enemy in attack range with a clear attack line and that enemy is a hero or lane minion. This single-candidate policy avoids choosing between the conflicting nearest and queued targets above. The room sends `0425` only to the controlling gameplay connection, after declaration and while the target remains visible and selected. Topic 4 of the build-147219 specification identifies the receiver's local-controller scope.

All three ARAL `042F` records name wire actor 1501. Each is immediately followed by a self-applied `043E` definition 683, binary16 duration bits `4300` (3.5 seconds). Their effect instances in stream order are 5363, 11126 and 15121. The host sends the pair to registered players with current sight, including Alpha's controller, and to authorized observers with the declaration. The capture shows a remote witness. The controller receives the same state transition under host policy.

A surviving reboot recovers in place. Alpha's native content sets the reboot pool to 600–2600 HP across levels, plus 65% of bonus maximum energy, and specifies a recovery fraction of 0.4. The separate pool can take lethal damage during the 3.5-second window. All three recoveries reset Prime Directive and Core Charge, set the Reboot cooldown and apply self-effect 684. In two recoveries a subsequent `0441` names the new 684 instance and sets the same duration (85 or 75 seconds). The host sends the absolute duration after its application in the recovery batch. The third recorded `0441` sets 26.4475 seconds on an existing 684 instance after a skill upgrade.

## Glaive in b98d3255

The Android and Windows records for Glaive and his three talents match byte for byte.
The independent packet subsets are [Afterburn](../crates/game/src/modes/aral/fixtures/glaive_afterburn.tsv)
and [Twisted Stroke and Bloodsong](../crates/game/src/modes/aral/fixtures/glaive_bloodsong.tsv).
The tests rebase actor 1504 and slot 20 to the control connection's actor 1500 and slot 16.

* **Afterburn** — All three selector-0 plays travel eight units at speed 30. Two
  aim points are closer than the landing. The second origin correction follows
  `0403`. Projectile 21 uses three copies of the caster slot, then detonates
  at the landing with flag zero. At landing, 408 lasts five seconds, range
  increases by one, and selectors 9–11 point to 1. The two punts stun for 0.8 s
  before the 5.5-unit knockback at speed 22. Both consume 408 via `0445`.
  Death at #19226 clears range and keys 1, 9, 10 and 11 without that cancellation.
  The table also has a selector-4 distance variant. No observed play establishes
  a grant condition for it.
* **Twisted Stroke** — Seven selector-2 plays precede their hits by 92–114 ms.
  The critical weapon hit uses word 15 and the extra crystal hit uses 3.
  Their cleaves use 75 and 67. Other critical attacks use 5 and 65. The
  observed minion cleaves deal half damage. The host approximates the arc
  with a three-unit search around the victim restricted to the forward half.
* **Bloodsong** — Learning C grants a second 410. Each of 34 landed attacks,
  outgoing or from an enemy hero, grants its own permanent 411 after damage.
  The simulation caps stacks at 20. Selector 3 spends 1, 6 and 16 stacks in
  the recording. All three clears address the first 411, including the one
  after death and respawn. Attribute deltas 23 and 24 use a fused multiply
  and subtract against the previous rounded total. This matches all 74 wire
  floats. The weapon hit uses the previous vamp rate and the crystal bonus
  uses the new one. The three swings check range independently, round raw
  damage before mitigation and clear the stacks 0.5 s after the first hit.
  The recorded rank-one talent casts give 68/20/10, 113/32/16 and 202/58/29
  against minions. Only the first swing of the last cast hits 1501.
