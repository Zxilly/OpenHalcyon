# Android CE game wire coverage

The Android reader table supplies 171 opcode entries. Fixed sizes in that table include the length and opcode and precede encryption padding. Some entries have variable sizes, and recorded server messages can have multiple forms. A reader entry establishes that the client recognizes a frame shape. The typed decoder extracts the fields listed below and preserves opaque bodies for other opcodes. [Reader table](../crates/protocol/src/spec/metadata.rs) · [Typed decoder](../crates/protocol/src/lib.rs)

## Build 147219 catalog

The Rust `Opcode` registry maps all 173 rows of the operator's `protocol_spec/protocol.csv` to canonical names and 16-bit values. For example, `ActionModifyCooldown` is `0x0428`. Use `str::parse::<Opcode>()` for a name, `Opcode::try_from(id)` for an ID, and `as_str()` or `raw()` to retrieve either representation. Human-readable Serde formats write the canonical string and accept a registered name or unsigned numeric ID. Binary Serde formats encode the numeric ID. CE game frames carry the ID as two big-endian bytes. Unknown frames retain their numeric ID and body in `Message`.

The catalog supplies direction and phase for all entries. For the 118 published layouts, `Message::spec_view()` reads named fields from a native or padded body. The view preserves float bits and borrows byte arrays. Specialized readers accept verified alternate forms. The six-byte `045E` fixture carries hero and flags, while the eight-byte Android packer carries hero and skin. The supplied plaintext server ACK is a constructed sample. The network handshake uses the ACK recorded on Android connections.

Set `HALCYON_PROTOCOL_SPEC` to the local specification directory and run the following from the repository root.

```powershell
python tools/import_protocol_spec.py $env:HALCYON_PROTOCOL_SPEC
cargo test --locked -p halcyon-protocol --test opcode_names
cargo test --locked -p halcyon-protocol --test operator_spec -- --ignored
```

The fixture test checks named fields in all 147 samples, including recordings and binary-constructed examples. The server emission matrix tracks the events that generate messages during play. [Opcode registry](../crates/protocol/src/opcode.rs) · [Field layouts](../crates/protocol/src/spec/catalog.rs)

The inventory tools verify byte-level round trips on every complete input. The
live audit reproduced the encrypted length prefix and ciphertext for all 1,824
client frames and 398,293 server frames in the nine recorded sessions. The VGR
audit reproduced the timestamp, length, opcode and body of all 43,160 records in
14 chunks. Unknown operands and padding pass through intact. Gameplay support
for individual actions is listed in the [server emission matrix](server-emissions.md).
The static inventories cover [38 unsampled fixed actions](static-actions.md)
and [all 48 tags ignored by the Android receiver](outbound-actions.md).

| Opcodes | Message | Implemented behavior and evidence |
| --- | --- | --- |
| 0x0005, 0x03E8 | Hello and player UUID | Control and game sockets are associated with the reserved player. The native client connected for the draft. |
| 0x042B | Actor visibility mutation | The codec reads and writes actor ID, index, state bits and two independent mask bytes. A padded capture retains the six following bytes. The 3,999 Solo VGR records used eight index values, two state values, seven distinct first masks and one second mask. The meanings of individual bits for observer or team visibility remain unresolved. [Native field study](https://github.com/TurnaboutHero/vainglory-replay-decoder/blob/f4743be743564e3aadef1566499fe25d9d0f9ffc/vg/docs/NATIVE_EVENT_TRACE_2026-09-06.md) |
| 0x0000, 0x0006 | Clock and heartbeat | Clock float and heartbeat are decoded and echoed. |
| 0x03E9, 0x0454, 0x0453 | Setup, game mode, hero and skin catalog | Server sends mode settings and catalog strings before the draft roster. The Android client displayed the picker. |
| 0x0459 | 5v5 draft roster | The server encodes timers and 16 seat records, including occupied seats, team, player or bot identity, template, skin and lock state. The native client displayed selections and lock confirmation. |
| 0x045E, 0x045F, 0x0455, 0x0463 | Hero, skin and lock | The server validates available choices, updates the roster and acknowledges the control message. |
| 0x03EE, 0x03F3 | World roster and actor spawn | Replay-derived roster and spawn fields include entity and template IDs. Spawns also carry skin, team, position and health. Unidentified fields use defaults. |
| 0x03F4, 0x042E | Move and position | On a running game channel, movement updates the owning seat's simulation command. The server emits visible positions. Covered by local game-socket tests. |
| 0x0411, 0x0412, 0x0415, 0x0416, 0x0436, 0x043A | Learn, cast and confirm | The Idris B and Lorelai A/B/C paths bind the captured target and selector to a registered human seat. Learning spends a skill point. Cast confirmation follows an authoritative release. [Ability evidence](native-abilities.md) |
| 0x0439, 0x043D, 0x044B | Shop request, grant and removal | The game checks actor ownership, price and inventory. Upgrading a component emits removal and grant messages. |
| 0x041D, 0x041C | Entity stat and modifier | Stat updates include entity, value and stat type. The shop also sends modifier changes when adding or replacing items. |
| 0x0458, 0x046B, 0x046D, 0x046E, 0x0471 | Draft control traffic | The server echoes these observed messages. Their individual fields and effects need further evidence. |

The local Android replay contains 43,160 records across 14 chunks. The original client also rendered a live Solo Bots battlefield and produced touchscreen movement on its draft connection. The repository records the live exchange separately from the offline evidence. [Game encoders](../crates/game/src/replication/messages.rs) · [Client verification](protocol-coverage.md)
An independent decoder documents actor 1505 with the same template across a roster and multiple 0x03F3 spawns. Its measured first-spawn skin differs from the later spawn and roster values. Consumers should preserve these per-record values. The decoder's separate VGReborn report concerns HTTP APIs and supplies no live draft-to-world exchange. [First-spawn evidence](https://github.com/TurnaboutHero/vainglory-replay-decoder/blob/f4743be743564e3aadef1566499fe25d9d0f9ffc/vg/docs/H5672_SPAWN_SKIN_2026-10-14.md) · [VGReborn analysis](https://github.com/TurnaboutHero/vainglory-replay-decoder/blob/f4743be743564e3aadef1566499fe25d9d0f9ffc/vg/docs/VGREBORN_PROTOCOL_ANALYSIS.md)
A successful base-shop purchase records the exact price paid, the new item instance and any consumed instance in the simulation. Players receive the observed 0x0439 acknowledgement first. Bot decisions produce the same currency and equipment changes directly. The server uses signed 0x041D stat 6 for purchase debits and for each actual killer or nearby ally gold award. A visible actor's initial spawn and reconnect snapshot include its current equipment and combat stats. If a purchase coincides with first visibility, the snapshot grants each held instance once. Authorized observers receive the full view. The supported upgrades consume one Weapon Blade for Heavy Steel or Six Sins when present.

The local VGR export contains 153 modifier records (0x041C) and one item removal (0x044B). The typed reader exposes the actor, source, float value, stat and trailing flag bytes for modifiers. For removal it exposes the actor, item instance and trailing 16-bit field. Tests check synthetic big-endian values and truncated records. The full wire readers also expose the 32-bit actor, attribute layer and SET/ADD mode, and the two additional resource flag bytes. The room encodes shop changes as layer-one additions and next-level thresholds as layer-zero sets. Local VGR output includes the padded bodies used on the game socket. [Attribute and resource field study](https://github.com/TurnaboutHero/vainglory-replay-decoder/blob/f4743be743564e3aadef1566499fe25d9d0f9ffc/vg/docs/NATIVE_EVENT_TRACE_2026-09-06.md)

The staged same-socket handoff can be tested alongside the separate game connection. The original post-lock hellos alone do not establish their role. [Solo Bots transport and regression tests](../crates/game/src/modes/scene/mod.rs)
## Read-only record variants

A full pass over all 43,160 local VGR records using `ReplayReader` and `Message::fields` produced 43,160 records with decoded structural fields or a confirmed header-only form and zero wholly opaque records, with zero decoding errors. A typed record may expose only a prefix. `Message::body` retains the complete body, including padding.

| Opcode | Recovered fields and limits |
| --- | --- |
| 0x03ED, 0x046F | Fixed 64-byte leading text. The 0x03ED reader also consumes big-endian words at offsets 64 and 68. The latter participates in a lookup. |
| 0x03F2, 0x03F3 | The local 0x03F2 replay family contains 1,208 bodies of 122 bytes and 215 of 126 bytes. Its definition, skin and actor are 32-bit big-endian values at body offsets 0, 4 and 8, shared with the longer 0x03F3 spawn. Other 0x03F2 lengths remain opaque. The earlier scoreboard label conflicts with the measured records and native receiver trace. |
| 0x03F8 | A selector byte followed by two unaligned big-endian floats. The local replay contains both 9- and 14-byte bodies. |
| 0x042B | Leading entity reference followed by visibility fields on recognized body lengths. |
| 0x043E, 0x043F | Buff application prefix with target, source, binary16 duration, instance and definition index. The long form also carries a stack count and four extra words. [Fields and archive checks](#buff-application-records) |
| 0x045A | Full six-player ARAL rosters use sixteen 161-byte slots, two leading timing floats and a bounded tail. The native archives contain complete frames. [ARAL layouts](aral.md) |
| 0x045C, 0x0471 | Sixteen six-byte entries in 0x045C, each with a reference and two raw bytes. The 0x0471 prefix contains one reference and one flag byte. The local replay and the Android reader sizes agree on these prefixes. |
| 0x0458, 0x046D, 0x046E, 0x0470, 0x047C | The receiver/emitter evidence supports one control byte. Its gameplay meaning remains unresolved. |

Independent source details include the receiver's actor resolution, leading-text conversion, control offsets and length variants. [Native roster study](https://github.com/TurnaboutHero/vainglory-replay-decoder/blob/f4743be743564e3aadef1566499fe25d9d0f9ffc/vg/docs/NATIVE_ROSTER_2026-10-04.md) · [Receiver and record families](https://github.com/TurnaboutHero/vainglory-replay-decoder/blob/f4743be743564e3aadef1566499fe25d9d0f9ffc/vg/docs/EVENT_SEMANTICS_2026-10-04.md)

## Health and death

The local replay contains 1,735 health impacts (0x041E) and 102 death actions (0x0430). The 147219 reader consumes 16 structural bytes for an impact and eight for a death. The replay bodies contain 22 and 14 bytes respectively. The impact prefix contains target and source references, a signed float operand and three presentation fields. Death contains the dying actor and the raw source. The codec retains each suffix. [Native impact serializer and receiver](https://github.com/TurnaboutHero/vainglory-replay-decoder/blob/f4743be743564e3aadef1566499fe25d9d0f9ffc/vg/docs/impact_wire_2026-10-16/01_NATIVE.md) · [Death evidence](https://github.com/TurnaboutHero/vainglory-replay-decoder/blob/f4743be743564e3aadef1566499fe25d9d0f9ffc/vg/docs/DEATH_EVENTS_2026-09-09.md)

The server sends negative applied damage and positive healing using the locally observed presentation tuple (5, 0, 0). Both actor references must be visible to the recipient. A victim visible on the previous tick remains eligible for its lethal impact and death. Spectators receive the full field of view, and per-player VGR recordings retain only combat events delivered to that player. The decoder's attack-target request (0x0424) and target-change action (0x0425) describe target selection. A corresponding CE input for a completed attack or ability cast still needs a trace linking the command to the action.

Hero deaths also emit the local modifier form with operand +1, layer 0 and operation 0. Attribute 42 increments the victim's death counter. Attribute 41 increments a hero killer's kill counter. The local replay contains six death modifiers and four kill modifiers with this layout. These counters follow the same visibility rule as the associated death. [Native counter fields](https://github.com/TurnaboutHero/vainglory-replay-decoder/blob/f4743be743564e3aadef1566499fe25d9d0f9ffc/vg/docs/NATIVE_COUNTER_FIELDS_2026-10-04.md)

## Additional action records

The native receiver's field conversions and the local replay agree on the following layouts. These paths are read-only. They preserve raw selectors, keys and unused bytes. [Native receiver branches and class associations](https://github.com/TurnaboutHero/vainglory-replay-decoder/blob/f4743be743564e3aadef1566499fe25d9d0f9ffc/vg/docs/vg-binary-event-candidates-2026-09-09-details.md) · [Cooldown layouts](https://github.com/TurnaboutHero/vainglory-replay-decoder/blob/f4743be743564e3aadef1566499fe25d9d0f9ffc/vg/docs/COOLDOWN_EVENT_FIELDS_2026-10-14.md)

| Records | Local evidence and interpretation |
| --- | --- |
| 0x040B, 0x0431, 0x042F, 0x0432 | Destroy, dead-state and undead-state records carry the actor reference. The respawn record also carries three position floats. In 55 same-chunk cases, the dead-state action followed the same actor's death by 1.73 to 4.25 seconds. The simulator has no separate dead-state transition at those delays. |
| 0x040D, 0x0415, 0x043C | The projectile action has two reference words and a float. The ability action has an actor, another reference and a selector. Local selectors include 8 through 15. A cancellation exposes two reference words. These server-side records cannot identify the native client's ability-button command. |
| 0x0428, 0x048A | Both cooldown records have an owner, lookup key and value. The shorter form adds a mode byte. The longer form adds a second float and six raw bytes. The ARAL lookup keys for Idris and Lorelai match the 32-bit FNV-1a hashes of internal ability names. Initial records for hosted slots are described in [native abilities](native-abilities.md#cooldown-keys-and-initial-state). |
| 0x041A, 0x041B, 0x0441, 0x0445 | All 12 actor/key pairs from ability override records recur in clear-override records. Buff-duration and buff-cancel records share 26 actor/key pairs. All corresponding actor references occur in local spawn records. |
| 0x042C, 0x048C | `0x042C` (`CampVisibility`) carries a 6-byte body (`actor: u32`, viewer `index: u8`, `state: u8` = `(populated << 1) | visible`, 8-byte encrypted frame with zero cipher padding) across 248 Solo replay frames (`12` actors `6580..=6591`, templates `349`/`350`; transitions `None -> 0`, `0 -> 2/3`, `3 -> 1` on final camp monster `0x0430` death, and `0<->1`/`2<->3` fog toggles; zero snapshot repeats). [Solo neutral camps](solo-camps.md), [Server emissions](server-emissions.md). `0x048C` has two leading bytes and an unaligned float at offset 2; in the recorded tower form these bytes contain two scene slots and the first half of a float. [Tower target states](tower-aggro.md) |
| 0x03F9, 0x03FA, 0x03FB | The native movement receivers convert three floats after a selector, two references or one actor respectively. The decoder keeps the three values in wire order. |
| 0x0434, 0x043A | Level and grant-ability records carry an actor and a 32-bit operand. All nine Solo level records and all 209 hero level records across seven ARAL matches carry operand 1, including successive level actions on the same hero. Each authoritative simulation level gained emits one such action to viewers of that actor. The grant-ability operand is hero-specific. |
| 0x043A in Casual ARAL | The three ordered previews contain 138 grants across both teams. The host publishes bot grants for declared heroes before same-tick releases. Repeated grants retain the primary selector, including Varya C at 8. |

## The final 99 replay records

These counts cover one 14-chunk Android replay. The dispatch addresses refer to the original Android 147219 arm64 image. In the table, W denotes a 32-bit word explicitly converted from network order, H a converted 16-bit word, and B an unconverted byte. Values appear in wire order. The action reader exposes raw operands and preserves remaining bytes.

| Opcode | Records | Android dispatch | Layout and corroboration |
| --- | ---: | --- | --- |
| 0x03EF | 1 | 0x82bfa8 | Header only. The Android constructor takes no data from the body. The single padded example has six zero bytes. Windows reports a one-byte formatter, so other padded variants stay opaque. |
| 0x03F1 | 1 | 0x82bfc0 | One team word and a reason byte. Android takes the low byte of the word and the reason. The end-request class in Windows and the live Android control capture have different contexts. Recording continues after this record. |
| 0x0403 | 11 | 0x82c92c | 5W + 1B, auto-move. Word 0 matches a spawned actor in all 11 records. |
| 0x0406 | 10 | 0x82d048 | 8W, auto-orbit. Words 0 and 3 both match spawned actors in all 10 records. |
| 0x0407 | 4 | 0x82ca1c | 4W, cancel-orbit. Word 0 matches a spawned actor in all four records. |
| 0x0409 | 7 | 0x82ca60 | Actor, world X/Y/Z and one flag. The seven-capture ARAL comparison below identifies flag 1 at respawn. |
| 0x040E | 15 | 0x82bb60 | 6W + 1H + 2B, fire projectile. |
| 0x0410 | 3 | 0x82cb58 | 4W + 1B, detonate projectile. |
| 0x0416 | 21 | 0x82cba4 | 4W + 1B, play ability. Word 0 matches a spawned actor in all 21 records. |
| 0x0419 | 1 | 0x82cc0c | 6W, location effect. Word 1 matches a spawned actor in this example. |
| 0x041F | 6 | 0x82ccc0 | 2W passed separately to the game-mode-variable constructor. |
| 0x0443 | 1 | 0x82d760 | 3W passed separately to the buff-stack constructor. |
| 0x0446 | 1 | 0x82baa4 | 2W passed separately to the buff-timeout constructor. |
| 0x044C | 2 | 0x82d3e0 | 5W + 1B, item activation. |
| 0x0478 | 14 | 0x82cf5c | 2W + 1B, minimap phase. Word 0 matches a spawned actor in all 14 records. |
| 0x048D | 1 | 0x82d8fc | 1,612 structural bytes. Android consumer 0x81DFC0 reads 16 player slots by column with ten BE32 item identifiers per slot. The decoder exposes verified player, team, damage, farm and net-worth columns, including unused slots. |

The projectile owners, movement targets, ability inputs and remaining aggregate columns are unresolved. Actor matches establish value correspondence. Windows class names provide context for the independent Android field-width and endian-conversion evidence. The named statistics agree with Android offsets, strides, field widths and destination layout. [Action-family research](https://github.com/TurnaboutHero/vainglory-replay-decoder/blob/f4743be743564e3aadef1566499fe25d9d0f9ffc/vg/docs/vg-binary-event-candidates-2026-09-09-details.md) · [Statistics consumer research](https://github.com/TurnaboutHero/vainglory-replay-decoder/blob/f4743be743564e3aadef1566499fe25d9d0f9ffc/vg/docs/evidence/2026-09-08-endgame/native-static-analysis.md)

## Android draft settings and roster consumers

In the original Android 147219 arm64 library, the 0x03E9 dispatcher at image address `0x82B8D8` copies 101 bytes and converts five big-endian words. Offsets are relative to the message body, after the opcode. The Rust decoder exposes the original bits and retains the suffix starting at +100.

| Body offset | Android draft capture (1 record) | VGR world headers (14 records) | Evidence |
| --- | --- | --- | --- |
| +0 | 1500 | 1500 | The consumer copies this word into a local structure. |
| +4 | 1 | 0 | The dispatcher can clear this word depending on the result of a local check at `0x823FDC`. The consumer tests the resulting value for zero. |
| +8 | 0x0000FFFF | 0 | Converted 32-bit word. Its application meaning is unresolved. |
| +12 | 0 | 0 | Converted 32-bit word. Its application meaning is unresolved. |
| +96 | 0x3F800000 | 0 | Converted 32-bit word. The decoder preserves its bits; the consumer evidence does not establish a float unit. |

The +4 consumer at `0x8292E4` passes the zero test to `0x81A3DC`, which sets flag bit `2` on `fsm+0x1D8` (`0x819DB0`): from State `0`, nonzero enters State `1` (Draft) while zero enters State `2` (Pre-load); from states above `0` (including active rejoin after reconnect), `0x81A3DC` directly invokes `0x8BD794(SceneLoadingMgr, 1)` when the sub-FSM gate passes. State `2` (`0x818EF4`) polls `0x841EA0(fsm+0x1848)` and transitions to State `3`. State `3` `OnEnter` (`0x8191B8`) runs `0x81A69C` — which checks sub-FSM `[fsm+0x350] == 2` and invokes `0x8BD794(scene, 1)` -> `SceneLoadingFSM` State `1` `OnEnter` `0x8BCBD8` -> `0x82754C` to send `0x046E` — and then calls `0x8277A4`, which pairs `GetLocalActorId()` (`0xBEDCE4`) with boolean client setting `0x1C` (`0x8F1F70(0x1C)`) to send `0x0471` (also re-emitted on setting changes in `0x8F2198`). Meanwhile `SceneLoadingFSM` (`0x8BC540` / `0x8BD82C`) sets bit `0x200` on `[scene+0x2C4]` and sends `0x046D` (`0x827678`) once local assets and the controlled hero finish loading; `0x0470` (`0x8BD54C`) sets bit `0x400` and triggers transition `1` (dismissing the loading screen), gated on bit `0x200` whenever `0xBEAB64()` is nonzero.

The 0x0459 receiver at `0x8E07C4` forwards to a registered listener. One resolved virtual target, `0xA7D890`, returns immediately. Another, `0x8E1018`, walks up to 16 records with a 161-byte stride and checks the occupied flag and entity reference. For the matching record it saves team and slot, and caches the hero template when the lock flag is set. It then notifies subscribers. This callback does not read either leading timer or directly open a socket. The existing Android log establishes lock confirmation and a later connection attempt. Identifying the dial trigger requires the active subscriber or state-entry binding and its call order during a successful transition.

## Queue IDs and game mode labels

The room uses the same mode label in 0x03E9 on both sockets, 0x0454 on the control socket and 0x046F on the game socket. The original queue ID continues to identify the matchmaking pool.

| Queue ID or local alias | Wire label | Local evidence |
| --- | --- | --- |
| `5v5_bots_solo`, alias `solo` | `*GameMode_5v5_SoloBots*` | Android 147219 `joinLobby` and control capture, plus the VGR game setup. |
| `5v5_pvp_casual`, aliases `5v5_casual`, `casual_5v5` | `*GameMode_5v5_Casual*` | Android binary queue string and game manifest. A local server test follows the queue ID from CE RPC through the three wire messages. |
| `5v5_pvp_ranked`, aliases `5v5_ranked`, `ranked_5v5` | `*GameMode_5v5_Ranked*` | Android binary string and game manifest. The iOS parser also uses the native ID for ranked profile data. |
| `5v5_practice` | `*GameMode_5v5_Practice*` | Android binary string and game manifest. |
| `5v5_bots_coop`, `5v5_coop` | `*GameMode_5v5_CoopBots*` | Manifest label. The accepted queue spellings are local aliases. |
| `5v5_private`, `5v5_pvp_private`, `5v5_private_draft`, `5v5_private_bots` | `*GameMode_5v5_Private*`, `*GameMode_5v5_PrivateDraft*`, `*GameMode_5v5_PrivateBots*` | Manifest labels and local queue aliases. The first two aliases select the same private label. |
| `aral_casual`, alias `aral` | `*GameMode_Aral_Casual*` | Android binary string, game manifest and mode name in three archived ARAL game streams. |

An unrecognized queue ID uses the 5v5 Casual label. This mapping only changes the label. The existing queue roster and seat policy determine which seats contain humans. The legacy casual_aral queue uses six seats and full 0x045A rosters. The simulation uses the project lane. [ARAL mode](aral.md)

## Bot difficulty

The Android 147219 Solo Bots menu sent all five difficulty values to a loopback server. The native labels Very Easy, Easy, Medium, Hard and Very Hard sent `very_easy`, `easy`, `medium`, `hard` and `very_hard` respectively in the `joinLobby` payload. The server accepts either a JSON object or a JSON-encoded string. The original queue name remains unchanged.

OpenHalcyon's hero-bot decision intervals are 16, 10, 5, 3 and 2 ticks respectively at 20 Hz. These intervals are server policy. Omitting difficulty preserves the five-tick default.

In Solo Rise recording `c65272bb`, the five heroes on the player's team receive
`0x041C` attribute 4, layer 2, value 0.1 about 1.25 seconds after match start.
Subsequent `0x03F3` snapshots retain the percentage. The two Tonys provide
a comparison against the same jungle camp. At level one they deal 45.65
and 41.5 damage, and receive 9.6 and 19.2. Inara's first Dance of Leaves
against Idris deals 7.2 weapon and 100 crystal damage.

The server enables this assistance only for an explicit `very_easy` selection
in `5v5_bots_solo`. This mapping is an inference from one recording with
mode variable value 1. The recording omits the lobby request. The implementation
adds 10% of level-scaled base weapon power, scales the team's non-item hero
crystal damage by 1.5 and halves incoming enemy weapon and crystal damage to
its heroes. Other difficulty settings and the default keep normal stats.

The equivalent optional field is available on `POST /api/v1/queue` for supported 5v5 bot queues. Admin room responses expose the selected difficulty. Local queues match only identical difficulty selections. In a pool, the selected difficulty and cadence are included in the existing rules digest while the Raft queue schema and default digest are preserved. Only new workers advertise the variant digests. Drain active variant rooms and let capacity offers expire before downgrading a host.

## Draft acknowledgement and natural match results

Android 147219's captured Solo Bots draft returns a 0x0459 roster, echoes the first 0x045E selection, then sends 0x03F1 with team zero and reason 8. OpenHalcyon follows this ordering once per control connection. The Android consumer at `0x81AB88` returns directly for reason 8. This capture supplies the message order but does not identify a required battlefield loading signal.

Seven archived live ARAL matches each contain exactly one 0x03F1 immediately after the 0x048D statistics report. In five games the losing side's crystal died 6.049–6.104 seconds before this pair, the reported team was the opponent, and the reason was zero. The other two had reason 2 and no crystal death. A further 8–93 world updates follow the request. Held-out 5v5 playback also shows a reason-zero request in a crystal victory. [Independent playback results](https://github.com/TurnaboutHero/vainglory-replay-decoder/blob/f4743be743564e3aadef1566499fe25d9d0f9ffc/vg/docs/ENDGAME_HELDOUT_2026-10-05.md)

On authoritative crystal defeat the game host sends the winning team's number (1 or 2) and reason zero to active world connections and observers in ARAL, 5v5 PvP and 5v5 Solo Bots. The Android Solo Bots recording carries the same result action with team 2 and reason 2. Reason zero for a destroyed crystal follows the verified 5v5 crystal path. ARAL waits six seconds after the death. The local 5v5 host delivers the action in the final flush. Immediately before 0x048D and 0x03F1 close the stream, `Rooms::finished` commits `finish_match` / `abort_match` on an awaited `spawn_blocking` task (without holding the `Room` mutex across `.await`) and signals `Room::settled` before player or observer sockets issue `wr.shutdown()` (TCP EOF), preserving the 1-second stalled-client flush bound. Immediately before 0x03F1, the host writes a 1,612-byte 0x048D body with player, team and objective statistics from the same completed room. The player connection and authorized observers receive the ordered pair, and the local replay writer retains it. Rust E2E integration tests verify immediate CE `update` -> `post_match` -> `notifyExitPostMatch` -> `menus` after TCP EOF (`crates/server/tests/solo_lifecycle.rs`, `crates/game/src/transport/mod.rs`). Display of this result on an unmodified Android client still needs a complete native match.

Casual ARAL keeps the world clock running at normal speed between the
crystal shatter and the report. The five original crystal losses place
`0452` before the crystal's `0430`. Four pairs are adjacent. Game 00
records an unrelated `042E` between them at #98494. There is no `0476`
in any of the seven ARAL recordings. A hero receiving ordinary income
continues to receive 15 gold per second during the six-second interval.
The host omits the speed command on player and live observer connections
in this mode. Spectator playback controls remain available separately.

### Android 147219 Solo verification

On 2026-11-20 the locally configured Android 4.13.4 client (147219) entered 5v5 Solo Bots on the dedicated SwiftShader emulator. The server was built from `b09ef3082bde15c80954e533f7892d610ae846f5` with the base and supplemental delivery, using the generated manifests. It logged `046E` and `0471` on the original control connection before entering Running at 14:43:09.961 UTC+08. The client rendered the ten-hero loading page, the build picker, and Adagio with the live HUD. Joystick input moved the hero at game clocks 0:55 and 2:17, and the server received `03F4` and `03F5`.

Android recorded a native app exit at 14:45:51.900, about 162 seconds after Running. The server logged the first control disconnect at 14:46:12.436. Automatic guest recovery and session startup succeeded, and a second control connection authenticated into the same room at 14:46:20.069. The client sent `exitLobby` and the connection closed at 14:46:20.537. The server logged no new `046E` or `0471` on the recovered connections. Subsequent native exits prevented the battlefield from rendering again. The isolated test stopped at 14:47:53 with the room still marked playing and no persisted result, before the ordinary empty-room timeout. That run predates the shared control-stream and reconnect changes.

Later local tests on Android 147219 restored an active Solo Rise match
and a mixed ten-seat match. Windows 102405 under Wine stayed in the
latter game through an Android app restart. Both clients displayed
20:58 and the same 2–2 kill totals at surrender, then returned to the
menu. This run used eight scripted participants. It also exposed
missing bounty streaks on the returning seat. The current host
[restores them separately](native-progression.md#combat-counters).

**Final statistics coverage.** All seven archived ARAL endings and the Android Solo ending contain one 1,614-byte report body immediately before 0x03F1. The native reader consumes the first 1,612 bytes. Across these eight reports the 52 occupied player slots have team 1 or 2 and byte 255 at +0x50 plus the slot index. The 76 unused slots have player ID 0xffffffff, team 255 and byte zero in that column. Both report team IDs at +0x62c are present in all eight. Android's analytics consumer divides +0x640 by the sum at +0x63c and +0x640 for minion damage to structures. It divides +0x648 by the sum at +0x644 and +0x648 for minion damage to crystals. Both calculations require a positive sum. Across seven ARAL matches the two structure inputs reproduce the sums of negative 0x041E hits on turrets alone. The crystal inputs reproduce the corresponding hits on crystals. [Consumer analysis](https://github.com/TurnaboutHero/vainglory-replay-decoder/blob/f4743be743564e3aadef1566499fe25d9d0f9ffc/vg/docs/evidence/2026-09-08-endgame/native-static-analysis.md)

The public `StatisticsReport::encode` constructor initializes the observed inactive slots, including ten 0x0000ffff empty item IDs, and writes the caller's player and team measurements. The local audit decoded all eight reports into numeric inputs and rebuilt each 1,612-byte body exactly, excluding transport padding. The Android reader at 0x81DFC0 supplies the wire layout. The Android analytics consumers at 0x81c1a8–0x81ca0c and 0x81d324–0x81d628 identify the following additional inputs.

| Offset | Column or block |
| --- | --- |
| 0x240, 0x260, 0x270 | Counter-jungle farm (BE16), deaths by turret and scout camera uses (bytes). |
| 0x280, 0x2c0, 0x580 | Smurf score, average interactions per minute alive (BE floats), and item build. Android maps build values 0–4 to unknown, weapon, crystal, support and hybrid. |
| 0x300–0x57f | Ten BE32 completed purchases per player, padded with 0x0000ffff. |
| 0x590 | Nineteen BE32 auxiliary words. The reader copies these to a separate array. The constructor requires explicit values. Several are nonzero in each observed match and their field names remain unresolved. |
| 0x5dc–0x5fb | Per-team five-minute average net worth and level, then the corresponding ten-minute averages. |
| 0x5fc–0x62b | First Blackclaw capture, first Ghostwing capture, and first outer, mezzanine, inner turret and armory kills, in that order. All six time columns were zero for both teams in the eight reports. The sample does not establish nonzero units. |
| 0x62c–0x63b | Team ID, hero kills at five minutes, turret kills at five minutes, hero kills at ten minutes, turret kills at ten minutes, Blackclaw captures, Ghostwing captures and final turret kills. Each column contains two bytes in team order. |

The game snapshot uses the same actor IDs and teams as player info, including bot seats. [The outcome audit](../scripts/verify_match_outcome.py) checks the statistics against earlier events. All eight turret deaths at +0x260 follow the final attacker in 0x0430, including cases where a hero received the bounty and the 0x041C/41 credit. The final turret columns account for all 35 ARAL turret losses. All five crystal victories end with exactly five turret kills for the winner. Crystal destruction adds no kill here. ARAL leaves the first outer turret time at zero.

All six ARAL turret finishes awarded a hero the kill. In game 01 at
record #35862, turret 2012 finished hero 1504, hero 1503 earned 400 gold
and hero 1505 earned 200 for the assist. In Solo Rise, turret 2009 killed
1520 twice. Both deaths carried 041C/42 without hero credit or bounty.
The [combat audit](../scripts/verify_combat_counters.py) checks the scored
victim against 0430 and requires a direct hero finisher to receive the
kill. The outcome audit checks each team's final +0x63a count against
enemy turret deaths in both modes. The Rise crystal exclusion has been
tested on hosted victories. The original Rise match ended by surrender.

In Solo Rise `c65272bb`, the five damage columns for all ten players agree with the negative 041E operands. A lethal hit retains the full impact. At 43.044 seconds, actor 1522 has about 64.6 HP left when 1515 hits for 66. At 45.403 seconds, Varya hits actor 1523 for 96.074 with about 81.905 HP remaining. The host limits HP loss and lifesteal to the remaining HP. All 67 recorded outer turret hits, including 54 against minions, use presentation word 0, type 3 and flag 0. Solo ends by surrender before a hero hits an armory or crystal, so the personal structure column for these targets is only verified against local Rise replays.

Two ARAL matches reached five minutes and one reached ten. The 048D averages include 270 and 570 seconds of passive income respectively, plus other positive 041D gold deltas before the boundary. In ARAL 00, actor 1504's five-minute total of 9,265 includes 2,000 starting gold, 3,215 in other awards and 2,700 payments of 1.5 gold. The host samples after pending impacts and any [income due on that tick](native-progression.md#passive-income), before actor turns. This includes a last hit between seconds 299 and 300. The captures do not resolve two events at precisely the same instant. The personal net worth column drops the fractional coin. Team averages retain it. For example, ARAL 04 has 8,610, 8,540 and 6,577.5 on one team, with a reported average of 7,909.1665. Earlier results leave milestone columns zero. The ambient column at +0x1a0 sums the original 043F/44 amounts once per instance, excluding passive income.

Hosted live streams send an exact 0451 clock after income at 300 and 600 seconds. The outcome audit checks that all six seats have received the expected payments before using this marker. In the original recordings the 0451 messages miss the exact boundaries. The audit then uses the next passive payment as an upper bound. Events in the intervening fraction of a second can be ambiguous without a matching clock.

All 83 occupied item entries across the 52 players match tier-three equipment purchases. The records exclude infusions and components. ARAL 00 groups two Alternating Currents at their first purchase position despite three other purchases between them. ARAL 04 retains a sold Stormcrown and lists seven completed purchases. The host keeps up to ten entries. The recordings do not cover an eleventh purchase. The build classifier reproduces all 52 labels using weapon, crystal and other completed items. Both offensive categories together select hybrid in the single mixed example. Otherwise a strict majority of utility items selects support, ties favor the offensive type, and empty histories have label 1. Further mixed examples are needed to verify this rule generally.

In the seven ARAL reports, all 42 occupied `+0x270` bytes agree with the corresponding actor's mode-1 `044C` activations joined by actor and instance to a preceding `043D` Vision Totem grant (template 526). The [48 matched placements](live-captures.md#item-reorder-and-activation) exclude Scout Traps. The local producer counts successful camera deployments for their owning seat and saturates at 255. All 16 observed camera deaths separately paid the hero in 0430 five gold via 041D/6 without the bounty flag. No creep credit or XP accompanied these payments. A type-3 Scout Trap hit on a hero contributes to the owner's total damage to heroes and leaves the three damage school columns unchanged.

The local host filters placement coordinates by sight. In one hosted
`b98d3255` replay, player 1502 received two camera activations from
enemy 1503. A third camera, 3178, first appeared at 398.500 s with the
owner's `043E` aura and an initial enemy `042B` row of `03 03 07`
(required, available and auxiliary masks). Its first one-second health
drain arrived at 398.800 s. The camera was already in the brush when
the viewer gained sight of it. For such cases the outcome check counts
a distinct enemy camera on first sight only if its owner had a totem
grant, no activation remains to pair with it, and the aura and initial
visibility row confirm an existing device. New placements start with
zero auxiliary sight. Repeated declarations do not add uses. A camera
that stays hidden for the entire game cannot be verified from this view.

Across the eight full reports, all 42 players who dealt a negative 041E
impact to another actor have a positive interaction rate at +0x2c0.
The other ten have zero. In Solo, 1517 and 1521 each hit only jungle
monsters 75 times, yet their rates are 19.830566 and 24.442326. Actor
1516 has 17 self-heals and a zero rate. The [field comparison](../scripts/protocol_parity_fields.py)
groups outgoing hits, hero damage and interaction rates by player. Short
ARAL previews omit these columns. In two hosted Solo victories and
three hosted ARAL victories, all 38 seats dealt damage and reported
zero interactions. The counting rule remains unverified.

For ARAL, subtract the full duration of the first `0433` after each
`0430` from match time. Later countdowns repeat the same death.
This includes a final timer extending past settlement. The 34 positive
rates in seven full reports reconstruct one clock per match with less
than 0.042 ms spread. They imply 2,507 interactions. Counting negative
non-self hits at least one second apart before `048D` gives 2,514 on
the same streams. Only 16 of the 34 individual counts match.
See the [interaction rate checks](game-rules.md#interaction-rates-and-unresolved-statistics)
for the calculation and counterexamples. The Solo report lacks the
corresponding stream of initial timers.

Counter-jungle farm and smurf scores are zero in all 52 original slots.
All ten observed Solo jungle kills were on the killer's own side. Of
the nineteen words at +0x590, indices 0–5 and 7 are nonzero in every
report, and 16–18 only in Solo. The host leaves these analytics zero.


| Result field | Meaning in the hosted simulation |
| --- | --- |
| `damageToHeroes`, `damageToStructures` | Enemy hero impacts and personal structure impacts. ARAL counts only turrets in the personal structure column. Hosted Rise includes armories and crystals. The separate `damage` total also includes damage to minions. |
| `weaponDamageToHeroes`, `crystalDamageToHeroes`, `trueDamageToHeroes` | Impact values by weapon, crystal and true damage school. ARAL and Rise include the full lethal operand. Scout Trap hits only contribute to the all-school total. |
| `laneLastHits` | Enemy lane minions killed by that hero. Nearby heroes can receive gold or XP independently. |
| `laneLastHitsAtFive`, `netWorthAtFive` | Captured once at tick 6,000 (20 Hz). Both fields are omitted for shorter games. ARAL uses lifetime earnings, including money spent on items that were later sold or consumed. Other modes add carried gold to the acquisition value of equipped items, counting each component once. |

The `goldIncome` object separates `startingBalance`, `lastHitBounties`, `laneProximityAwards` and `passiveAwards`. The lane proximity ledger carries half coins between awards. The native ambient column includes each original fractional payout. Purchases spend carried gold without reducing lifetime income.

The result's `teams` array uses the simulation's team numbers 0 and 1 as array indices. Each team's `structureKills` records the number of enemy towers and crystals its units destroyed, including minion kills. `structureKillsAtFive` and `structureKillsAtTen` freeze these totals after tick 6,000 and tick 12,000 respectively. A match ending exactly on the milestone includes that tick's kills. Earlier endings omit the unreached snapshot. The `atFive` and `atTen` objects also capture team-average net worth and level, and cumulative enemy hero kills credited to allied heroes. Each average includes the actual team roster, including dead or computer-controlled heroes (three seats in ARAL, five in 5v5), and retains fractional values. The final `heroKills` counts hero-attributed enemy hero deaths. `turretHeroKills` counts enemy hero deaths caused by the team's towers, and each victim's `turretDeaths` counts the corresponding deaths. Player `itemTemplates` lists equipped shop template IDs in inventory order.

Each team's `firstEnemyOuterTowerKillSeconds` is the simulation tick of its first enemy outer tower kill divided by 20. The field is omitted until that kill occurs. The native first-objective fields are floats, but all eight reference reports have zero values for both teams across the six time columns, leaving their nonzero time unit unverified. `structureDamage.towers` and `structureDamage.crystals` independently sum enemy structure impacts from `minions` and `others`. ARAL and Rise use the same full operands as 041E for these sums.

The native report reflects the game systems and counters that this instance runs. Its zero values for absent jungle objectives and unavailable analytics describe this implementation. The original analytics values and nonzero objective time units still require independent comparison.
The protocol library can edit a caller-supplied, complete report through
`MatchStatisticsMut`. Its checked setters update a selected occupied slot,
team IDs or raw ratio inputs. Re-encoding retains unused slots, unidentified
columns and the original padding. [Statistics codec](../crates/protocol/src/packets/match_ui/statistics.rs)

## Solo replay and live position / actor declarations

The 14 local Android Solo VGR chunks contain 140 full actor declarations
(0x03F3). Each chunk repeats one full declaration for each of the same ten
heroes, with no repeated full declaration for an actor within a chunk. There
are 130 bodies of 746 bytes and ten bodies of 750 bytes. The first compact
structure declarations and later entity updates use other opcodes. These
chunk-local roster snapshots do not show a full reintroduction at a visibility
transition.

Seven played April live ARAL captures contain one opening set of six distinct
hero 0x03F3 declarations each, all with 750-byte decrypted bodies. The
server used 0x042E for 62,855 position
updates in those matches. Each decrypted body is 14 bytes, with a big-endian
actor ID at offset 0, two big-endian floats at offsets 4 and 8, and two zero
bytes at offsets 12 and 13. Every referenced ID was declared earlier in the same capture.
The current position encoder writes the actor as a zero-extended 16-bit ID,
then the two floats. Transport padding produces the observed two zero bytes.
This is evidence for the live shape and not evidence of the Solo transport's
choice of opcode.

The Solo replay contains no 0x042E. It contains 4,397 0x03F8 records with a
one-byte selector and big-endian floats at offsets 1 and 5. All 4,045 14-byte
bodies have five trailing zero bytes, and 352 bodies are nine bytes. Live
0x03F8 can echo a point-command destination, as documented in the live capture
audit. A destination and a current position represent different state, and
the selector has no verified general mapping to the simulator's actor IDs.
The server continues to replicate authoritative positions with 0x042E and gate fresh 0x03F3 / 0x03F2 declarations, inventory restoration (`0x043D` / `0x041C`), and Solo structure buffs (`0x043F`) on per-connection `!scene_views[seat].knows(id)` rather than `!visible[team].contains(&id)`. Actors already declared on the connection (including all 10 opening Solo heroes and previously sighted structures or units re-entering from fog) continue receiving 0x042E position updates without duplicate 0x03F3/0x03F2 declarations, additive `set_mode=0` 0x041C modifiers, or duplicate 0x043F buffs. Solo bot navigation (`solo_bot_paths::Paths::append`) resolves each bot's registered hero slot (`14..=23`) from `ActorSlots::from_roster` across alternating-team rosters, `solo_slots.released` unconditionally frees minion/neutral slots on `Event::Death` (including fog deaths and disconnected/unconfirmed deaths), and VGR sanitization (`recording.rs`) retains mask-0 Solo lane minion snapshots across all three lanes (routes `0..=2` for team 1 and `3..=5` for team 2). Verified live Solo visibility-transition traffic would be needed to replace the position policy with the native one.

## CE session recovery during play

For a seat in an active match, CE startSessionForPlayer and update use the
same player UUID and persisted match ID, host and port as first entry.
Guest recovery may rotate the platform session credential. The game seat UUID
and match ID remain stable across that rotation. Native protocol references
list proxy_host and proxy_port as optional relays. Direct routing uses host
and port.

An Android app restart trace shows getPlayerForGuestAccount,
startSessionForPlayer, getPlayerInfo and update around a successful game
TCP authentication, followed by exitLobby. The menus response in the older
official exitLobby sample describes the idle case. During active play, the CE
adapter responds to exitLobby with the ordinary playing state and keeps the
seat and endpoint. Canceling an outstanding offer and leaving post-match keep
their existing behavior through `exitLobby`. The separate `notifyExitPostMatch`
acknowledges the current finished result, or succeeds when none remains. An
active queue, offer, or game rejects the acknowledgement and retains its
assignment. The restart trace establishes that the client calls
exitLobby after reauthentication. In the later emulator test the client
recovered its active assignment and sent 046E and 0471 again.

Rise, Fold and ARAL rejoin snapshots preserve the roster, including fallen
heroes. After the 03F3 declaration of a fallen actor, the connection
receives 0430 with source `0xffffffff`, 0431 and the remaining 0433
timer. This sequence restores presentation without crediting a second
death. The existing slot receives one 0432 on revival. A running ARAL
scene restores all six hero slots and declares destroyed towers with
zero HP. A hidden opponent starts at its public pad. The host clears
the returning owner's AFK flag after the scene write, even if that
owner is still dead. The ARAL rejoin sequence is covered by local
tests. The seven played recordings show other seats' reconnect flags
but do not include a returning seat's own snapshot.

On a shared control connection the queue receives the running snapshot
under the room lock. Subsequent ticks include deltas while the returning
player loads the map. The [ARAL rejoin test](../crates/game/src/replication/aral_tests.rs)
checks that a returning seat receives the pad relocation and revival
after 0471 while 046D is pending. A seat that sent only 046E receives
neither. Scene confirmation gates input. At initial start
all human seats must confirm before the host releases the game clock.
The first shared snapshot and a reconnect on tick zero are distinguished
by the room phase.

Control connections (`ch == 0`) enforce a 600-second read timeout (`90` seconds on `ch == 1` data channels). `Room::attach` still rejects concurrent duplicate connections while an existing `ch == 0` socket is healthy (`"unavailable seat"` EOF), but if the existing `ch == 0` peer has already stalled (`*stalled.borrow()` or closed sender channel), an authenticated replacement cleanly detaches the stale generation and takes over the seat without waiting for the 600-second read timeout.

The native Solo control stream acknowledges an accepted 0x03F5 point request
with 0x03F8. ARAL uses the same action for accepted 0x03F4 and 0x03F5
destinations. Of 37,568 ARAL paths, 504 referred to the receiving player,
4,976 to an ally, 9,620 to an enemy hero and 22,468 to other registered
actors. The 504 paths for the receiving player match 482 incoming 0x03F4
and all 22 incoming 0x03F5 requests by coordinate bits and slot. Other
receivers see the path when the moving hero is currently visible and
registered on their native stream. Authorized observers see both teams.
The path carries the commanded destination. Subsequent 0x042E frames
carry positions reached by the simulation.

In all seven played ARAL captures, actors 1500–1505 used slots 16–21 in
actor order, independent of team. This was true in all 42 opening hero
declarations. The ARAL host uses the same slot on opening, rejoin and later
hero declarations. The packet and reconnect behavior are covered by local
socket tests.

### Halcyon Fold Ranked draft

The observed queue ID `ranked` selects `*GameMode_HF_Ranked*` and reserves six human seats, three per side. The standard draft keeps those six actor identities and teams across setup requests. The remaining roster rows are inactive. The archived Ranked capture ends in draft. It supplies no active Halcyon Fold spawn positions, navigation geometry or economy values. Hosted play after this draft uses the validation layout. The `ranked_5v5` queue selects `*GameMode_5v5_Ranked*` and retains ten hero slots.

### Buff application records

The Android reader sizes and the independent Windows formatter research agree on 16-byte and 34-byte native bodies. The common big-endian prefix has target and source actor words at +0 and +4, binary16 duration bits at +8, an unaligned instance word at +10 and a 16-bit buff-definition index at +14. The long form adds a 16-bit stack count at +16 and four raw words at +18, +22, +26 and +30. Their numerical meanings remain unresolved. The codec exposes the original duration bits even for negative values, signed zero and NaNs. [Independent buff wire-layout notes](https://github.com/TurnaboutHero/vainglory-replay-decoder/blob/f4743be743564e3aadef1566499fe25d9d0f9ffc/vg/docs/re_dictionary/buff_status/README.md#wire-layout-boundary)

| Source | 043E body 22 | 043F body 34 | 043F body 38 | Later 0441 / 0445 / 0446 |
| --- | ---: | ---: | ---: | ---: |
| Seven ARAL server streams | 44,346 | 0 | 17,018 | 385 / 1,398 / 18 |
| Solo VGR export | 8,038 | 3,111 | 4,136 | 54 / 131 / 1 |

Every duration change (0441), cancellation (0445) and timeout (0446) above matches a previously observed target and instance in its own stream. In one steady ARAL sequence, 043E carried target/source 1501, instance 4992, definition 689 and duration bits 0x4800. The later 0441 carried the same target and instance with f32 value 8.0. A separate application carried target 5131, source 1502, instance 5133 and duration bits 0xBC00. The subsequent 0445 identified target 5131 and instance 5133. These examples establish the join key. Deriving a specific ability effect or assigning a meaning to negative duration requires further evidence.

The longer archive forms have six and four bytes beyond the respective native formatter layouts. All those suffixes in these two corpora were zero. The reader and checked constructor preserve any suffix bytes supplied for the observed lengths, including nonzero bytes. The archive producer build remains unmatched; no equivalence between the long records and the shorter formatter's runtime behavior follows from the common prefix. Repeated VGR chunk snapshots can carry the same instance.


The 13 non-opening Solo checkpoints in c65272bb use 34-byte `043F`
for all 3,111 applications. Each target and instance occurs at most
once per checkpoint. The host applies this layout to
[camera controllers](aral-item-activation.md#restoring-a-camera) and
[Ace](aral.md#ace) regeneration. Live control messages remain compact.
The [Ace test](../crates/game/src/transport/recording/keyframe.rs)
checks that a seek seven ticks after the team wipe preserves the
grant's instance and encodes 9.65 remaining seconds at binary16
precision. A matching compact rejoin grant adds no second copy.

## ARAL peer scene entry

All 18 captured `0x03ED` messages name another roster member. The first
64 bytes carry the same handle as that member's declaration. The two
big-endian words at +64 and +68 identify the zero-based seat and its hero
actor. Each is immediately followed by a zero `0x046E` and a `0x0471` for
that same actor. The receiving seat had already completed its own scene
request in all 18 cases. Sixteen notifications preceded the start action.
The final registration byte was 1 in sixteen cases and 0 in two; both
appear before and after start. The host relays the supported authenticated
flag-1 scene entry to the other ARAL seats whose own hero registration has
been written. The encrypted six-seat test checks the order, handle, seat
and registered actor for five successive arrivals.

### Bytes that vary with match state

The parity report flags body offsets that change in only one of two matches.
These follow the match and are not constants:

- 0x043F +22..25 is the second raw word. Locally it is nonzero only for
  definition 610, where it carries one axis of Skye's landing line. The Solo
  reference never applies definition 610.
- 0x041E +12 is the high byte of the 16-bit presentation word. Local values
  above 255 include 394 (Skye) and 458 (Lorelai). The official 8033dd36 stream
  contains 1034, so the high byte is in use. No official stream here contains
  458, so that particular value has no independent confirmation.
- 0x042B +7 is the second mask byte. In the local Solo match it is nonzero only
  on template 392 devices, which the Solo reference never spawns.

0x043E and 0x043F +10..11 are a real difference. They are the high half of the
buff instance. Official instances stay below 17,400 and never move to another
target or definition. Local ranges encode their owner in the high bits, reach
`0x7000_0000`, and reused 61 instances for a different target or definition in
one Solo recording and 33 in one ARAL recording. That match also applied over
97,000 instances, mostly definitions 61, 187 and 217, so renumbering alone
would still pass 65,535. This is not corrected yet.

### ARAL and Solo Rise pre-respawn relocation

All 63 flag-1 `0409` actions in seven recordings pair one-to-one with the next `0432` of the same hero, including the first and last occurrences. Each immediately precedes a same-timestamp `042E` with identical actor and X/Z. The coordinates exactly match that hero's opening pad. Relocation height is 1.3 on team 0 and 1.5 on team 1. The later respawn followed in 0.177–0.423 seconds (median 0.304). Resource, visibility and some inventory updates can intervene before the respawn. The traces include eight relocations of the recording player's hero, 29 of allies and 26 of opponents.

In the three ARAL previews (`ff8a37e1`, `8033dd36`, `b98d3255`), each of 28 hero respawns has a preceding `0430` and exactly one flag-1 approach. The `0432` coordinates match the approach on both teams. All six respawns in Solo Rise `c65272bb` are enemies. Each has a flag-1 approach with the same zero-height position as `0432` and no paired `042E`. Neither sample set has an extra flag-0 teleport between the approach and revival.

The host schedules the approach six 20 Hz ticks before revival. A registered viewer who received the hero's `0430` can see its fixed return pad even in fog. Other opponents still need sight of the pad. An authorized full-scene observer with the actor registered receives the same approach. The host records the landing in the receiving seat's position mirror to avoid a second teleport at revival. Health, simulation position and sight remain unchanged by the approach.

## Initial game-mode variables

All seven played ARAL streams sent the same six consecutive `041F` actions within the first scene batch following the seat’s `046E` and `0471`. The six actions share one capture timestamp and immediately precede the initial tower aggro records. Android Solo repeats the six keys in section zero at replay time 4.0 seconds before the scene acknowledgments. Subsequent Solo sections have no such records.

| Big-endian key, in order | ARAL word | Solo word |
|---|---:|---:|
| `f53cc2dd` | 0 | 0 |
| `4ccccfe4` | 0 | 0 |
| `4eb4dfc1` | 0 | 0 |
| `224ff1a2` | 5 | 1 |
| `7c9ddf52` | 0 | 0 |
| `e674f03d` | 0 | 0 |

Every action has a big-endian 32-bit key and value, then six zero alignment bytes. The hosted native modes emit the measured sequence on initial scene load. The captures supply neither variable names nor live changes to these values.

## Actor flags

The Android scoreboard uses `03EA` for AFK and `03EB` for deserter. A `03EC` reconnect clears both flags. The nine TCP captures contain ten AFK sets, six reconnects and zero deserter sets. The host emits AFK when a player's last established world channel closes during play, and reconnect after the replacement stream receives its world declaration. In running ARAL rooms, five uninterrupted minutes of absence on the 20 Hz simulation clock add the deserter flag once. This is a host scoreboard rule and has no account or currency consequences. Late participants and authorized observers receive AFK followed by deserter for each applicable seat. Reconnecting clears both flags and restarts the clock for any later disconnect. A stale close from a previous socket generation has no effect.
[First setter](https://github.com/TurnaboutHero/vainglory-replay-decoder/blob/f4743be743564e3aadef1566499fe25d9d0f9ffc/vg/docs/evidence/2026-09-09-binary-events/branches/03ea.c.txt) · [Second setter](https://github.com/TurnaboutHero/vainglory-replay-decoder/blob/f4743be743564e3aadef1566499fe25d9d0f9ffc/vg/docs/evidence/2026-09-09-binary-events/branches/03eb.c.txt) · [Clear](https://github.com/TurnaboutHero/vainglory-replay-decoder/blob/f4743be743564e3aadef1566499fe25d9d0f9ffc/vg/docs/evidence/2026-09-09-binary-events/branches/03ec.c.txt)

## Offline AI player-view replay

Run the ignored game test with an absolute path to a new directory whose parent already exists.

```powershell
$env:HALCYON_QA_AI_REPLAY_DIR = 'D:/Temp/openhalcyon-ai-blitz'
cargo test --locked -p halcyon-game offline_ai_blitz_generates_native_owner_replay -- --ignored --nocapture
```

The fixture runs a seeded Blitz Solo room to its natural result. The stock AI drives player-team seat 0, and the standard recorder writes that seat's private view. The manifest marks seat 0 as a bot. The test prints the match UUID, the time and target of a recorded Ringo basic attack and its matching weapon impact, and the artifact path. Keep the match directory together with its manifest, seat header and VGR chunks for host-side analysis. The private server archive is a filtered server-to-client view with synthetic keyframes. It is separate from the replay the original client records and opens from its settlement screen.

## Native replay from a live QA player seat

The opt-in build is `cargo build --locked --release --bin openhalcyon --features qa-ai-owner`. During an isolated QA window, set the `HALCYON_QA_AI_OWNER` environment variable to the authenticated QA player's UUID. The first matching Blitz Solo room claims the opt-in only after the owner finishes loading the world. Subsequent rooms and other accounts retain ordinary control. The room event **QA AI controls authenticated owner** identifies the match that consumed the opt-in.

Enter the selected room from the original client and leave gameplay controls idle after loading. The stock controller drives the selected actor on the authoritative simulation tick. Authentication, visibility, roster and settlement continue using that player's normal seat. The host sends authoritative movement for the AI-driven actor because that client has no local input to predict. At the natural settlement scoreboard, select **Replay** without leaving the app or starting another match. Correlate the original client playback with the matching private replay manifest and an observed action's actor ID, time and effect. Restore the ordinary server build after the QA window.

Run the full offline behavior suite with
`cargo test --locked -p halcyon-game offline_ai_behavior_batch -- --ignored --nocapture`.
It runs six Halcyon Fold 3v3 and six Blitz rooms, including a same-difficulty roster side swap.
The swapped roster generates a new seed. The other cases vary the roster and the bot difficulty.
Each command needs its own fresh absolute `HALCYON_QA_AI_REPLAY_DIR`.

The per-match replay remains the seat-zero client view. The accompanying `audit.jsonl` comes from
the authoritative Room and includes both teams. Event rows retain the tick and original intra-tick
sequence. Actor context gives the tick-end state (or the tick-start state for a removed actor).
The damage row preserves the simulation's damage school, critical, absorbed and projectile fields
alongside the HP before and after the individual effective HP impact. Fully absorbed attacks
without a simulation damage event are outside that HP-loss count. Death rows carry the credited
killer, and native lane-minion templates exclude summoned units from that denominator. The summary scores
distinguish credited last-hit gold, proximity gold, and passive gold. Camp rows report actual
member IDs and scheduled spawns. An emptied camp is a kill-based clear only if the corresponding
member deaths support that interpretation. Hero samples preserve positions and active orders once
per second. The summary records the exact decimal simulation seed, difficulty, actual roster,
team stats and natural outcome. Every populated seat was controlled by the existing AI.
