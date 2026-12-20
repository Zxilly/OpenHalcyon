# ARAL respawn timer

Seven played ARAL captures contain 103 server-to-client 0x0433 records. The
actor is always a hero declared in the match opening. Fourteen records
identify the recording seat, 48 an ally, and 41 an opponent. The body
starts with the big-endian actor ID and a big-endian float duration in
seconds. The six remaining bytes in every captured body are zero.

Seventy-four timers arrived within 300 ms of a recorded death for the same
actor. The other 29 followed later. The samples range from about 0.57 to
50 seconds. In all 63 cases where the next lifecycle marker for the actor
was 0x0432, its arrival was within 0.18 seconds of the timer's prediction.
This supports a remaining-duration value and establishes that it can be
refreshed during the same death. The captures do not establish a regular
refresh cadence or a fresh-connection sequence for recovering a dead actor.

For a new ARAL death, the server sends the fractional delay on the
[mode's timer curve](native-progression.md#aral-respawn-timers) and
revives the hero on the first tick at or after expiry. An opposing team
receives a timer only when the death was eligible for its combat stream.
An ally already known to the receiving side can receive a timer even
when the killer is hidden. The timer carries no source or coordinates.
An authorized live observer receives the same countdown through the
observer view. A tower loss refreshes the dead defenders' remaining
times without changing their deadlines. The host restores a fallen
hero on [reconnect](game-wire.md#ce-session-recovery-during-play) with the existing slot, a death
whose source is `ffffffff`, the dead state and the remaining timer.
That recovery sequence comes from local compatibility tests.

## Platform protection and speed

The 121 grant lasts 1.5 seconds and refreshes every half second on
the hero's own platform. Of 4,613 negative hero impacts in the seven
captures, the earliest after a 121 for the same life arrived 1.496
seconds later (01 #30107–30269). These are receive times. The host
uses the grant's duration and allows damage on the expiry tick.
The [storm contacts](rule-casting.md#varyas-strike-markers-and-travel)
and [Bulwark](aral-orbit.md#hosted-mobile-bulwark) retain hit markers
and Travel loss even when the victim takes no damage.

In 00 #73684–96 and 01 #29570–80 a recently revived hero is already
outside the pad when contact occurs. The host keeps 121 through its
remaining ticks off the pad during the post-respawn speed window.
Interrupting the speed does not remove 121. The captures leave open
whether other departures receive that grace period. The opening
countdown's public pulses alone do not protect heroes in the lane.

The [63 respawns](../crates/game/src/modes/aral/fixtures/respawn_pulses.tsv)
each give one two-second recharge (251) and seven five-second speed
grants (253). All [15 cancellations](../crates/game/src/modes/aral/fixtures/respawn_speed_contacts.tsv)
name the first 253 of that life. Twelve immediately precede a negative
041E, including minion attacks. In 00 #73696, #100665 and 01 #29573
the cancellation follows the sight pair without damage. In 07 #32201
and #32218 two hits cancel the same instance during one update.

The [host](../crates/game/src/modes/aral/shop.rs) remembers the first
instance it sent to each connection. On reconnect it sends the remaining
active speed as one extended grant. An interruption prevents restoration
until a new pulse. All fifteen observed cancellations followed the seventh
pulse. Earlier interruptions and reconnects are covered by local tests.
