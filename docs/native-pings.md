# Map pings and HUD quick messages

The [seven ARAL match streams](live-captures.md) contain 84 server map pings and 48 server HUD quick messages. The [fixture](../crates/game/src/modes/aral/fixtures/hud.tsv) records all 132 bodies by capture ordinal and packet index. Neither opcode occurs in the client direction in that archive or in the separately examined Android Solo VGR. All senders in the fixture are declared heroes.

## Packet layout

| Opcode | Big-endian fields | Recorded forms |
|---|---|---|
| `044E` | Actor at +0, target at +4, three floats at +8/+12/+16, selector at +20, qualifier at +21 | 41 tactical points with no target, 13 targeted tactical pings with three zero floats, 30 self-targeted social pings. Qualifiers range from 1 to 3. |
| `044F` | Actor at +0, selector at +4, target at +5, float at +9, operand at +13, five transport padding bytes | Six recommendations, four item timers, five ability timers and 33 presets. |

Both use `ffffffff` for an absent target. The [Rust codec](../crates/protocol/src/packets/match_ui/hud.rs) preserves unknown selector values, float bits and padding. The [independent readers](https://github.com/TurnaboutHero/vainglory-replay-decoder/blob/f4743be743564e3aadef1566499fe25d9d0f9ffc/vg/docs/vg-binary-event-candidates-2026-09-09-details.md) support the field widths. The observed bytes establish the actor-first order.

## Selector behavior

The 1,096-byte `HUDQuickMessageSet` instance and its pointer table match between Android 147219 and Windows 102405. Following the pointers puts GLHF at `0x3c8` and GG at `0x408`. Only these two entries have a one at offset `+0x1c`. The host interprets it as the opposing-team display flag.

| Selector | Asset meaning | Host checks and delivery |
|---|---|---|
| 0 | Recommend item | Requires another declared allied hero, zero value and a known item template. |
| 1 | Item cooldown | Requires no target and a positive finite value. The operand must identify an equipped item on cooldown with no available charge. The host supplies its remaining seconds. |
| 2 | Ability cooldown | Same timer form for a learned ability. All five observations use operand 2. A and B use the inferred zero-based slot order. The host sends remaining time including an empty charge reservoir. |
| 3–11 | Missing, not ready, together, be careful, teamfight, vision, need help, sorry, don't give up | No target, both numeric operands zero. |
| 12–13 | Good luck, have fun and good game | Same empty operands. Also displayed across teams. |

The [room handler](../crates/game/src/modes/hud.rs) binds requests to the seat's active world stream and declared sender. Tactical selectors 2–5 keep the point for a location or the declared, visible living actor for a target. A targeted tactical response clears all three coordinates. Selectors 7–11 require the sender as target. Their positions are retained, including the two nonzero samples. The default pack in `KindredSocialPingsManifest` maps them to thumbs up, smile, frown, cheers and okay. Opponents must see the sender for a social ping.

The recorder received 62 allied and 22 opposing pings, plus 36 allied and 12 opposing quick messages. These observations do not establish which messages the native HUD displayed. The host keeps tactical information and presets 0–11 on the sender's team. It excludes HUD traffic from spectator and recording streams. The shared 300 ms per-seat pacing limit is a host choice. The shortest same-sender interval in the sample was 368 ms.

An [isolated Windows 102405 check](windows-client.md) adds an inbound observation. Selecting “We need vision.” on the English HUD sent a 22-byte `044F` body on the control stream. The Practice host decoded and accepted selector 8.
