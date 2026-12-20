# OpenHalcyon

OpenHalcyon is an independent Rust server project for the Vainglory Community Edition clients on Android (147219) and Windows (102405). Operators run their own instances. The design supports single-host games and matchmaking between trusted peers.

The workspace targets stable Rust. The MIT license covers the project's original implementation. Supply any client-derived data locally.

## What works today

A single instance accepts both builds by default. To enable both on an older
installation, remove the top-level `client_build` setting from `server.toml`
and restart. Keeping `client_build = "android-147219"` or
`client_build = "windows-102405"` restricts the instance to that build.
Both clients need to reach the same advertised host. New instances enable
CE guest talent levels (rare 10, epic 10, legendary 5). On an existing
instance set `unlock_all_talents = true` to use those levels, or keep it
disabled for [local progression](docs/local-content.md). See the
[session contracts](docs/protocol-coverage.md) and
[Windows client checks](docs/windows-client.md).

The original Android 147219 and Windows 102405 clients each completed local
5v5 and Blitz Solo Bots matches, displayed the results and returned to the
menu. Android ran on an isolated emulator and Windows under Wine. The 5v5
runs covered the three lanes, 18 turrets and six armories. An earlier Android
run crashed during play. Its cause remains unknown. The
[single-socket tests](crates/server/tests/integration/solo_lifecycle.rs)
cover bot routing, slot recycling, reconnect and settlement independently.
See [native checks](docs/protocol-coverage.md) and [Solo lanes](docs/solo-lane.md).

The Rust game host runs a match through crystal destruction and settlement.
An integration test starts three independent server processes, signs two CE
guests into separate home nodes over HTTPS, and opens their encrypted game
sockets on the third node. Both guests return to menus with one identical
result after an election during play. A separate host-restart test verifies
that losing the room aborts the match on both homes. [Process tests](crates/server/tests/support/process_pool.rs)

Six encrypted ARAL protocol clients can play on a lane reconstructed from seven
archived matches. The simulation uses the recorded team pads, tower and crystal
positions and staggered waves. Idris and Lorelai accept their evidenced native
skill-learning and casting requests. Their combat rules describe which parameters
come from published data and which are local tuning.
[ARAL](docs/aral.md) Â· [Idris](crates/sim/idris.md) Â· [Lorelai](crates/sim/lorelai.md)

## Server architecture

The headless Bevy App starts the local services and manages room settlement. Each hosted match owns one Bevy ECS world for actors, projectiles, persistent abilities and vision devices. The room runs an ordered fixed-tick schedule, so an earlier actor's damage or movement is visible to the next actor. Independent rooms can advance concurrently. Tokio handles sockets and HTTP, Diesel persists instance state, and OpenRaft coordinates matchmaking among peers. [Runtime and federation](docs/runtime-and-federation.md) ¡¤ [Simulation](crates/sim/README.md)

## Run an instance

```sh
cargo build --locked --release -p openhalcyon
target/release/openhalcyon init --dir runtime --host localhost
target/release/openhalcyon serve --config runtime/server.toml
```

On Windows the executable is `target\release\openhalcyon.exe`. Set `--host` to a name or IPv4 address that the client can reach. An Android emulator on the same workstation can use `10.0.2.2`. Initialization writes a local TLS certificate, signing key and one-time copy of the generated admin password into the instance directory. Set file permissions for the service account. For a public installation, configure a certificate trusted by your clients, the advertised host, and the dashboard's exact HTTPS origin.

The bootstrap endpoint is `http://HOST:8080/kindred/live/147219-status-redirect`. It advertises the HTTPS platform on port 8443. Notifications use port 2112. Newly initialized instances also advertise XMPP with STARTTLS on port 5222. Sign in to `https://HOST:8443/admin` as `admin` using `initial-admin-password`. Game rooms advertise their own TCP ports.

Paths in `server.toml` are relative to that file. Game data (units, items, entity manifests, the 0x0453 draft catalog, combat constants, native abilities, talents, stores, skins, localization and Detour navmeshes) is bundled directly into the binary via `GameData::builtin()` and versioned with `RULES_VERSION` (`openhalcyon-ce-4.13.4-v1`). For optional archived talents and skin manifest responses, set top-level `manifests_dir` before any TOML section. Only manifest payloads are consumed from those two responses. Keep private captures outside the checkout. Native Solo uses the three-lane layout. Legacy ARAL uses its measured single lane.

In the operations panel, **Game data** opens the searchable catalog and its localized messages. The catalog guide lists the embedded assets, runtime consumers and regression tests. [Supplemental game data](docs/supplemental-data.md)

Run `openhalcyon check-data` before connecting a node to the pool. It validates the built-in data pack, compiles the same rules as the server and parses every embedded walk and visibility mesh, including maps outside the active queues. The JSON report includes pack counts, tile totals, `rulesVersion`, `rulesDigest` and `contentDigest`.

An operator with a decoded draft trace can regenerate the ordered list of 0x0453 hero and skin names via `openhalcyon export-catalog --trace /private/match_decoded.jsonl`. Keep private research traces outside the checkout.

To forward a fixed range through a firewall, set the top-level value
`game_port_range = { first = 7100, last = 7131 }`. Forward those TCP ports
to the same numbers on the host. `max_rooms` limits simultaneous admissions.
Each room has one listener, and active spectators use additional listeners
from the same range. Optional `[admission]` thresholds cover `tick_p99_ms`,
`process_cpu_percent`, `rss_bytes` and `egress_bytes_per_second`. A CPU value
of 100 is one logical processor. The dashboard reports the sampled values and
whether the host is accepting new games. Set top-level `replay_dir` to enable
private VGR recording.

## Development

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace --all-targets
cargo run --release -p halcyon-sim --example lane_bench
```

The TCP codec and replay parser live in `crates/protocol`, the CE JSON-RPC and notification handlers in `crates/ce-platform`, and guest persistence in `crates/platform`. Game connections deliver commands to `crates/sim` through `crates/game`. Match allocation, replicated state and federation integration live in `crates/matchmaking`, `crates/federation` and `crates/peer-play`. The administrative router and dashboard are in `crates/admin`.

- [Runtime, bots and peer matchmaking](docs/runtime-and-federation.md)
- [Player REST, long polling and WebSocket events](docs/player-api.yaml)
- [Management API](docs/admin-api.v1.yaml)
- [Run a three-node pool](docs/operating-a-pool.md)
- [Configure inventory and game currency](docs/local-content.md)
- [Configure operator attestations](docs/provider-attestations.md)
- [Chat protocol](crates/chat/README.md)
- [Simulation and bot rules](crates/sim/README.md)
- [Adding game rules](docs/game-rules.md)
  covers cast admission, timed effects, combat, per-view delivery and replay tests.
  See the worked examples for [casts](docs/game-rules.md#casting-rules-and-evidence),
  [equipment](docs/game-rules.md#verifying-equipment-and-recovery) and [rewards](docs/game-rules.md#verifying-rewards-and-match-results).
- [Load test](tools/bench/README.md)
- [CE protocol coverage and client verification](docs/protocol-coverage.md)
- [Game messages and known fields](docs/game-wire.md)
- [Seeded gameplay QA and original-client replay evidence](docs/seeded-gameplay-qa.md)
