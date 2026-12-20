# Tower target states

Every one of the 738 ARAL server frames for `048C` maps its first byte to a previously declared tower slot. Template 300 accounts for 537 frames and template 301 for 201. An active target occupies the second slot byte in all 299 assignments. Its latest declaration identifies an opposing hero or lane minion in every case, with 201 team-one towers targeting team two and 98 in the other direction. Each assignment changes the target held in the preceding record for that tower. Of 439 clears, 264 follow an active target, 70 initialize a tower and 105 repeat a clear. The aggregate uses all seven played ARAL captures, updating slot ownership at each compact or full declaration. [Capture method](live-captures.md)

All 111 records in the separate Android 147219 Solo VGR have the same form. Template 340 has 43 target assignments and 56 clears. Templates 339 and 341 each have six clears. The independent Windows action-class study identifies the action and the unaligned float conversion. Neither the symbol nor the data establishes a unit for the float. [Independent action evidence](https://github.com/TurnaboutHero/vainglory-replay-decoder/blob/f4743be743564e3aadef1566499fe25d9d0f9ffc/vg/docs/vg-binary-event-candidates-2026-09-09-details.md)

| Offset | Representation | Observed values |
|---|---|---|
| +0 | Byte | Tower scene registration slot |
| +1 | Byte | Opposing target slot when active, 255 when clear |
| +2 | Big-endian float | 9.0 on all 849 records |
| +6 | Byte | 1 when active, 0 when clear |
| +7..13 | Seven bytes | Zero on all 849 framed bodies |

## ARAL rotation and release order

All 1,137 tower `0415` records in the seven matches have an immediately following compact `043E` with the tower as both target and source, duration bits `4066` and definition 61. This includes 371 basic attacks, 302 turns, 232 stops and 232 idle plays. Every basic attack names the current target in the tower's most recent `048C`. The table uses “turn” for selector 1 targeting the new actor, “stop” and “idle” for selectors 2 and 3 targeting the tower itself. Each of these plays includes its own reveal.

| Observed transition | Count | Wire order |
|---|---:|---|
| Initial idle state | 70 | Clear |
| Acquisition from idle | 264 | Assign, turn |
| Living minion to hero | 35 | Assign, turn in 33 cases, assign alone in two |
| Living target lost | 102 | Clear, stop, clear, idle |
| Target died | 130 | Stop, clear, idle |
| Tower died | 35 | Clear only |

The second clear on each living loss and the three towers already idle at death account for all 105 repeated clears. A target counts as dead after `0430` until a matching `0432`. The 130 dead targets comprise 124 minions and six heroes. The median delay from target death to clear was 102 ms (18–196 ms), and from tower death to clear 103 ms (66–181 ms). All 225 reacquisitions after an idle play arrived later, with a median gap of 106 ms. The host approximates each interval as two 20 Hz ticks and checks the current target again when idle ends. It emits a turn on every direct switch. The condition for the two missing turns and five additional standalone turns remains unknown.

In match 08, records 9303–9305 assign slot 17 to tower slot 7, then turn actor 2007 toward hero 1501 and apply the reveal. Records 10125–10130 show the double clear when that hero survives. Records 7476–7480 show the single clear after minion 4444 dies.

Lane attacks include a position between the play and reveal. All 4,193 `0415` records for templates 287, 288 and 289 are followed by a 14-byte `042E` body naming the attacker and the same self reveal. In match 00, records 6265–6267 show actor 4537 attacking 4536, correcting to (0.5, 4.5), then receiving definition 61. Each release keeps its own position and reveal even when several actors attack in one tick. In match 02, records 16938–16941 even repeat actor 6438's identical position on either side of the play. [Attack replication](../crates/game/src/replication/npc_attack.rs)

The only remaining self reveals for these five templates belong to deaths. Each of 702 lane deaths and 35 tower deaths has exactly one `043E` for the fallen actor after `0430` and any `041C` modifier reversals. Match 00 records 6848–6849 show the minion case, and 17257–17260 show a tower dropping both damage modifiers first. Other intervening messages include a `041D` resource update to hero 1505 in 11 deaths in match 01 and a `0445` cancellation in four deaths in match 08. A later projectile impact can extend simulated visibility without a second wire reveal. [Lane deaths and tower awards](../crates/sim/src/maps/aral.rs) · [Tower falls](../crates/sim/src/maps/aral/turrets.rs)

## Solo Rise rotation and release order

In `c65272bb`, all 18 towers first clear their target. Each of the 42 acquisitions from idle and the single switch from a minion to a hero sends `048C` before `0415/1`. Records 12404–12406 assign slot 20 to tower slot 9, turn 2009 toward 1520 and reveal 2009. All 71 shots name the current lock. The 34 target deaths give stop, clear and idle, as in records 14464–14468. The eight living losses have one extra clear before the stop. The recording ends before any tower falls.

The median delay from target death to clear was 88 ms. Reacquisition after idle took a median 140 ms, with six of 39 reacquisitions sharing the idle timestamp. The host checks again after two ticks and allows an earlier lock on an attack reveal. Each of the 198 tower plays and 969 lane plays has an immediate self `043E/61` with duration bits `4066`. Of 79 lane deaths, 64 have the reveal immediately after `0430` and 15 have one intervening cancellation. The recording contains no `042E` and no additional reveal on impact. [Lane death feedback](../crates/sim/src/ecs/score/lane.rs)

All 14 tower reveal intervals change the seven non-owner `042B` masks from 1 to 3 and back. The owning team's mask stays 15. Records 17233–17239 and 22367–22373 show both transitions for tower 2011. The host keeps this mask elevated across overlapping self reveals. [Solo visibility](../crates/game/src/replication/mirror/rise.rs)

The host emits the current target after the tower and target have been declared to that receiver. It clears the state when the target dies, becomes hidden or loses its registered slot. It restores the state when the tower becomes visible again or a fresh native scene registers both actors. Each recipient sees changes to its own view. Authorized observers use independent scene registrations and can see both sides. [Room replication](../crates/game/src/replication/slots/tower_aggro.rs) · [Tower rotations](../crates/game/src/replication/slots/tower_aggro/rotation.rs) · [Wire codec](../crates/protocol/src/packets/combat/zones_orbits.rs)

## Selection acknowledgments

The 2,268 server `0424` records contain a target word and a flag. In 1,736 records the word resolves to a declared actor and the flag is zero. Another 520 reference declared actors with flag one. The remaining 12 use the all-ones word and zero flag. Four originating client selections received byte-identical acknowledgments. The server perspective supplies no attacker field for the other records. There are only five `0425` frames. None immediately follows a matching `0424` in the next 15 records within 120 ms. The host therefore limits `0424` output to the authenticated, accepted originating selection. [Client request inventory](live-captures.md)
