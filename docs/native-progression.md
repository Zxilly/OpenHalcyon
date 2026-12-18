# Native hero progression

All 42 opening ARAL hero declarations across seven local played matches
start at level 4 with zero progress and a 90-point next-level threshold.
The simulator applies three units of the selected hero's stat growth and
starts each seat with four spendable skill points. Draft reselection
reloads the hero's base stats and reapplies growth once. The measured
Lorelai level-four maximums are 1116.76 HP and 450 energy, and Idris's
level-four maximum HP is 1122.46.

The initial Solo declarations use level 1 and a 68-point threshold.
Local Solo level-two snapshots show 84, and the setter for level three
uses 100.
The separate H5810 replay recurrence check listed all threshold setters
from 84 to 244 in steps of 16. The ARAL captures use thresholds from
130 to 200 in steps of 10 on levels 5–12. The server limits these curves
to their corresponding native scene layouts.

| 0x03F3 body offset | Field |
| --- | --- |
| 294 | Current level, big-endian float |
| 318 | Current XP progress, big-endian float |
| 322 | XP threshold at the current level, big-endian float |
| 326 | Baseline restore gate, zero |
| 705 | Post-snapshot loop bound, one |

For actors already declared and visible, an XP gain is written as a
0x041D resource-8 addition. Each actual level increase then writes one
0x0434 increment and a 0x041C base-layer SET for attribute 39. The setter
follows the increment because the client's level action consumes the old
threshold. An actor declared in the same tick already carries the updated
XP and level, so the player replication path suppresses duplicate deltas.
Native XP still accumulates at level 12 and while a hero is dead. A level
gain while dead does not revive the actor.

Alpha adds two messages between the level increment and threshold setter.
The server adds the change in base Reboot capacity to attribute 44 and
sets resource 1 to the new full pool. The Solo replay (c65272bb) shows
zero current and 600 maximum alternate HP at level one, then 781.818176
for both after the first level gain. The ARAL stream (ff8a37e1) shows
the same ordering at every increase from level 4 through 12, including
one during Rebooting. Rounding each interpolated capacity to a float
before subtracting the previous capacity reproduces all nine observed
deltas. The current body's HP is a separate resource.

Run `python -B scripts/verify_hero_levels.py --solo D:/Temp/c65272bb --aral D:/Temp/ff8a37e1.jsonl`
to check the ordered messages, including the actor, mode, exact float
words and transport padding. The checker assumes base Reboot capacity
without extra energy from items. It covers 9 observed Solo and 93 ARAL
hero increments across four recordings. The checker skips tower
increments because they have no hero threshold setter.

Generic layouts retain their existing economy and thresholds. The
replication ordering and snapshot field values are covered by local
tests. The captures and offline reader evidence do not establish exact
native behavior for every modifier, mode or client build.


## Combat counters

The Solo recording and three ARAL previews contain 934 increments and
68 resets for hero resources 9–15. Both forms use flags `01 00`.
Increments are relative. Resets set a nonempty streak to zero. A hero
credited with a kill gets the kill increment even if a tower finished
the attack. Two uncredited tower kills in Solo update the death total
alone. In ARAL, a sole helper adds one to resource 12 and two helpers
each gain half. Both helpers receive a full assist on resource 11.

Across the four recordings, the killer's gold payment precedes attribute
41 and resource 9 in all 36 credited kills. Each of the 35 ARAL helper
payments precedes resources 11 and 12. Helpers divide half the kill gold
equally. The server keeps the resulting fractions across purchases and re-declarations.
The Solo recording contains no paid helpers.

A Solo checkpoint carries total assists and creep score in 03F3. It
does not encode the streaks used by the live bounty display. After a
reconnect, a fresh client receives absolute, nonzero 041D values for
resources 9, 10, 12 and 15. A reconnect never repeats a payment or a
kill. During a running shared match the returning player receives
combat events from the next tick after the scene snapshot. This keeps
declarations, projectile launches, impacts, deaths and announcements
together while the client loads. New input still waits for 046D.

Run `python -B scripts/verify_combat_counters.py --solo D:/Temp/c65272bb --aral D:/Temp/ff8a37e1.jsonl`
to check the pairs, flags, assist splits and streak resets.

## Hero bounties on ARAL, Rise and Fold

The [seven-match ledger](../crates/sim/src/ecs/score/aral_takedowns.tsv)
contains 72 paid defeats before crystal destruction. Seven final blows
came from a nonhero. The death record keeps that actor as the attacker.
The room awards the kill to the most recent enemy hero to deal damage
within ten seconds. Other eligible heroes share the assist pool, even
if they have died. The sample includes 29 solo kills, 26 with one helper
and 17 with two.

Android 147219 (`0xc9f0c4`) and Windows 102405 (`0x93903c`) read
the same four streaks. Start with 250 gold. Add 125 per kill after the
first and 75 per weighted assist. Deduct 75 per consecutive death.
The setting at +0x90 adds 5 per last hit in BattleRoyale_3v3 and 3 in
Standard_5v5 and Standard_HF. Clamp to 25–1,000 and then add 125 for
first blood. The calculation includes earlier kills during this tick.
An uncredited tower death adds a death to the scoreboard and leaves
these streaks intact. The four Rise awards from c65272bb are 375, 250,
175 and 181. On the final defeat the victim had one prior death and two
new last hits.

The [official 3.7 notes](https://www.vainglorygame.com/news/update-3-7-hero-item-balance-changes/)
describe the shared assist bonus and the 50% assist pool. The coefficients
above come from the later CE assets. One helper earns the entire pool.
Two helpers earn half each. The ARAL ledger verifies all 72 payments,
including fractional gold. Rise and Fold use the same ten-second damage
window. Applying equal shares to three and four helpers on Rise extends
the observed two-helper rule. The wallet accounts for 1/96 of a coin
so a quarter-coin bounty can be halved and divided by any of 1–4.
Neither larger case has an independent CE recording.

The spendable balance combines these fractions with the 5v5 lane
payouts. A 17.5 proximity award and an 87.5 assist together make 105
spendable coins in either order. The stack counter for definition 45
still rounds the 17.5 contribution to 18 independently.

The personal gold display has its own refresh threshold. Android 147219
at `0xac2aac` divides the gold by 100 and truncates the quotient.
The row calls `0xb123a8` only when this integer exceeds its previous
value. The formatter divides the current value by 1,000 and shows a
single decimal. Windows 102405 at `0x6f70ea` and `0x740390` uses the
corresponding multipliers. Two clients can display different tenths
for the same cumulative earnings if they refresh at different times.
Keep the original floating-point amounts on the wire.

## ARAL respawn timers

The host interpolates delay from 10 seconds at the start to 35 seconds
at six minutes, then to 50 seconds at ten minutes. It caps the delay
there. The wire carries the fractional seconds. The simulation revives
on the first tick at or after expiry. A lost tower updates the defenders'
remaining time without resetting it. The [timer ledger](../crates/sim/src/ecs/score/aral_respawns.tsv)
covers the 74 initial timers and 29 tower updates separately.

## Kill experience and level timing

Run `python -B scripts/verify_hero_xp.py --solo D:/Temp/c65272bb --aral D:/Temp/ff8a37e1.jsonl`
with additional `--aral` arguments for `8033dd36` and `b98d3255`.
The reader checks 72 single-precision payments for 36 credited kills
and the timing of 102 level increases across the four recordings.
The seven ARAL streams separately yielded 139 XP payments for 72
paid kills. The Rust fixture preserves the exact words and recipient
order. Two deaths after crystal destruction have no payment.

The base award is 6 XP plus 1.2 for each victim level above one. With
one recipient the pool stays at 100%. For a shared ARAL award the
attacker in 0430 determines the bonus and order.

| Final hit | Shared pool | Recipient order |
| --- | --- | --- |
| Hero | 120% | Finishing hero first, then descending actor ID |
| Tower or minion | 110% | Descending actor ID, regardless of kill credit |

In the second case the hero receiving gold can be absent from XP
recipients. In capture 8, frame 26972, actor 1502 received the kill
and actor 1505 received the entire 19.14 XP. In capture 4, frame
45736, actor 1502 received 17.556 before the credited actor 1501
received 25.4562. The three shared awards after nonhero final hits
involve two recipients each. A larger pool follows the same rule
pending a recording.

The level multiplier is `1 + 0.45 × (victim level − recipient level)`,
with a minimum multiplier of 0.1 as described in the
[experience notes](https://www.vainglorygame.com/news/update-3-7-hero-item-balance-changes/).
In ARAL the finishing hero has an independent multiplier. The remaining
recipients apply their multipliers sequentially to the rounded share.
The Solo sample contains only same-level single recipients. Rise and
Fold use the same pool sizes and apply each recipient's multiplier
independently pending a shared payout sample.

The check uses the observed XP recipients. Gold assists and XP recipients
can differ in the same kill. Their precise eligibility radii remain open.
The server still selects nearby living recipients.

In both scenes, crossing an XP threshold arms a level increase for the next
passive payment. The check uses the balance before that payment, and expects
the level message after the payment. This also applies to XP from neutral
camps. Varya uses the shorter payment interval described below.

## Passive income

The Solo replay's 0x03EF start marker occurs at 5.12 seconds. Near replay
time 45, nine heroes begin receiving 3 gold and 0.6 XP each second. The
tenth receives 0.3 and 0.06 about ten times per second. All ten open with
600 spendable and cumulative gold. In ARAL the first regular awards start
about 30 seconds after the start marker and total 15 gold and 1.8 XP per
second per seat. Among 42 seats in the seven captures, two receive 0.18 XP
approximately every tenth of a second.

In the four recordings with independently readable resource rows, only
Varya (template 413) receives the small pairs. Neither Varya is the viewing
seat. The Solo Varya is a bot. The two ARAL previews without Varya have
only ordinary payments. Each gold delta on resource 6 has flags `00 00`.
The next resource row is an XP delta on resource 8 for the same actor,
with flags `01 00`.

| Recording | Varya pairs | Ordinary pairs |
| --- | ---: | ---: |
| Solo `c65272bb` | 885 | 810 |
| ARAL `ff8a37e1` | 4,499 | 2,245 |
| ARAL `8033dd36` | 0 | 1,542 |
| ARAL `b98d3255` | 0 | 1,007 |

The host settles income once per second from 40 seconds in Solo and 30
seconds in ARAL, including during respawn. For Varya it sends ten smaller
pairs, two simulation ticks apart. Dividing the single-precision XP rate by
ten gives the observed words `3D75C290` and `3E3851EB`. Rounding the
decimal literals 0.06 and 0.18 directly would change the last bit.
The host accumulates the transmitted XP amounts at double precision.
Five hundred payments of `3E3851EB` total just below 90 XP. The next
eligible pulse crosses the level boundary.

The tenth payment coincides with settlement by design. The recordings do
not establish the exact starting phase. Before the first ordinary payment
to one reference seat, Solo contains seven small pairs and ARAL contains
eight. Visible hero declarations include the fractions already sent since
the last settlement in spendable gold, cumulative gold and XP. Solo and
ARAL use the full 32-bit snapshot restoration flag for gold.

Run this check on a complete recording with payments for all seats.
Repeat either argument for additional matches. The check compares observed
resource rows, including their float bits and padding. It cannot detect
a whole pair missing between two valid payments.

```powershell
python -B scripts/verify_passive_income.py --solo D:/Temp/c65272bb --aral D:/Temp/ff8a37e1.jsonl
```
