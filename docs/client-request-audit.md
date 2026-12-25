# Client request audit (4.13.0)

Client-to-server bodies compared with the codecs in `crates/protocol` and the handlers
reached from `crates/game/src/room/dispatch.rs`. Android addresses are the outer senders
in the arm64 `libGameKindred.so` (SHA-256 `cd1b8831…580a47`), which is where byte swaps
happen. Windows addresses are the matching senders in `Vainglory.exe`; `—` means the
sender was not located there, not that it is absent.

"BE" and "LE" describe the wire. Real clients pad each frame to an 8-byte block.

## Defects fixed

| Opcode | Client behaviour | Previous server behaviour | Fix |
| --- | --- | --- | --- |
| `0475 PauseTutorial` | The word is a state. The handler `0xc05f68` sets the time scale to 1.0 for zero and 0.0 otherwise (`0xbe2834` stores it). | `1` toggled. A repeated pause resumed the room, or the spectator timeline, while the echo kept the client frozen. | `PauseCommand::Pause` sets the paused state in the room, live observer and replay paths. |
| `0482 UnequipTalent` | The handler `0xc07ec4` looks up the echoed actor and does nothing when it is unknown. | An actor-0 request was accepted, then relayed as received, so no client cleared the talent. | The reply is rebuilt with the hero's own actor. |
| `0466 DraftSkipBan` | Android `0x82648c` and Windows `0x4d6360` both store the word without a byte swap. | Decoded and encoded as BE. | LE payload. Draft logic ignores the value, whose meaning is unknown. |
| `0483 InvalidateTalent` | The action's send slot (Android `0xc019c8`, Windows `0x94b060`) writes its actor. The handler `0xc019d0` switches the talent's effect off and leaves it equipped. | No dispatch arm, so the request was dropped. | Handled with the `0482` checks. The effect ends in the simulation and on every client, the talent stays equipped, and a rejoin receives the same state. Equipping a talent restores it. |
| `0418 PlayVoiceOver` | — | No limit. Each request reached every player who could see the hero. | One per 300 ms per seat, counted separately from HUD requests. |

## Layouts

| Opcode | Android | Windows | Body | Result |
| --- | --- | --- | --- | --- |
| `03E8` | `be2848` | `95bed0` | 64 bytes of text: at most 63 characters, then zeros | match |
| `03F4`, `03F5`, `03F6` | `826cdc`, `826e18`, `826f54` | `4d6540`, `4d6490`, `4d63f0` | BE f32 x, y | match |
| `03F7` | `827090` | — | u8 (0 or 1) | match, no server handling |
| `0411` | `be66b8` | — | BE u32 target, u8 selector | match |
| `0412` | `be67f8` | — | 3 × BE f32, u8 selector | match |
| `0413` | `be6958` | — | BE u32 target, 3 × BE f32, u8 selector | match |
| `0414` | `827418` | `4d6470` | u8, u8 (0 or 1) | match |
| `0418` | `be6ed4` | — | BE u32 actor, BE u32 line | match |
| `0424` | `826ba0` | `4d6510` | BE u32 target, u8 (0 or 1) | match |
| `0436` | `8272ec` | `4d6600` | u8 | match |
| `0437` | `be72a0` | — | BE u32 | match |
| `0438` | `be73d4` | — | BE u32, u8, u8 | match |
| `0439` | `be7518` | — | BE u32 actor, BE u32 item | match |
| `0448` | `be869c` | — | BE u32 instance | match |
| `0449` | `be87d0` | — | BE u32 target, BE u32 instance | match |
| `044A` | `be890c` | — | 3 × BE f32, BE u32 instance | match |
| `044D` | `be7654` | — | BE u32, BE u32 | match |
| `044E` | `be8d18` | — | BE u32 actor, BE u32 target, 3 × BE f32, u8, u8 | match |
| `044F` | `be8e88` | — | BE u32, u8, BE u32, BE f32, BE u32 (unaligned) | match |
| `0450`, `0457` | `be29b4`, `825768` | — | u8, always 0 | match, no server handling |
| `0455`, `0463`, `0465`, `046B` | `825510`, `826108`, `826360`, `826a74` | `4d6140`, `4d6230`, `4d6160`, `4d61a0` | u8, Android sends 0 | match |
| `045D` | `8259c0` | `4d6310` | BE u32, masked to 8 bits | match |
| `045E` | `825af0` | `4d6250` | BE u32 hero, BE u32 skin | match |
| `045F` | `825c48` | `4d62e0` | BE u32 skin | match |
| `0460` | `825d84` | — | u8 | match |
| `0461`, `0462` | `825eb0`, `825fdc` | `4d62c0`, `4d6210` | u8 | match |
| `0464` | `826234` | `4d61e0` | BE u32 hero | match |
| `0466` | `82648c` | `4d6360` | **LE** u32 | fixed |
| `0467`, `0468` | `8265b4`, `8266e4` | `4d62a0`, `4d61c0` | u8, u8 | match |
| `0469`, `046A` | `826814`, `826944` | — | u8, u8 | match |
| `0471` | `8277a4` | `4d63b0` | BE u32 own actor, u8 (0 or 1) | match |
| `0472`, `0474` | `be9254`, `be9388` | — | u8 | match |
| `0475` | `827904` | `4d6380` | BE u32 (0 or 1) | layout match, state fixed |
| `047B` | `8253e0` | `4d65e0` | u8, masked to 0 or 1 on Android only | match, no server handling |
| `0482` | `be9750` | — | BE u32 actor | layout match, reply fixed |
| `0483` | `be9884` | `94b060` | BE u32 actor | layout match, dispatch added |
| `0484` | `be7790` | — | u8 selection, 3 zero bytes | match |
| `0485` | `8271c0` | `4d65c0` | u8 | match |
| `0486` | `be78c4` | — | BE u32 | match |
| `048E` | `82528c` | — | BE u32, BE u32 | match, never sent |

## Dispatch checks

- The receivers of `0418`, `041C`, `0445`, `0481` and `0482` skip an unknown actor, unlike
  `043B` (`0xc01370`), so replies for them cannot crash a client that has not declared the hero.
- The `0471` receiver (`0xbec5d0`) ignores its own actor and unmatched ones. The final
  fallback arm in `receive` returns scene and draft requests to their sender only.
- Attack, item, ability and ping requests check ownership and target visibility. Vector and
  target item bodies, item sale and surrender require zero padding.
- HUD requests are limited to one per 300 ms per seat. Voice lines have a
  separate limit of the same length. The 300 ms is the server's choice, not a client value.
- On Android only the receive path (`0x827b30`, `0x82d92c`) constructs the `0483` action, so no
  direct request path was found. The server accepts it because the action has a send slot.
- `048E` is sent only when `0xca17a8` returns true, and that function always returns false.
- No direct branch reaches the Android senders of `0450`, `0457`, `0469` and `046A`. Calls through
  a pointer were not ruled out.
- The `03E8` body is copied as text (`0xd6a50c`, Windows `0x96c720`) with the last byte forced to
  zero. The server accepts a UUID or the first 63 bytes of its own token.

## Not covered

- The meaning of `03F7`, `0450`, `0457`, `047B` and `048E`. Their layouts are known, but they
  keep opaque views and the server does not act on them.
- Nothing here was checked against a running client.
