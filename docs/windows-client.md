# Windows client protocol checks

The desktop CLI runs the unmodified 4.13 Windows executable in a private
Wine session inside Ubuntu WSL. Run commands from the repository root.
It needs no Windows desktop capture, focus change, mouse movement or
keyboard input on the host. Software rendering uses CPU and RAM.

## Prepare once

Use the [Windows standalone download](https://bubbleland.org/download-vainglory/)
and extract it outside this checkout. The default path is
`../vg/windows-4.13.0/unpacked/Vainglory/Vainglory.exe`. Pass the containing
directory to `start --client DIR` for a different location. The CLI checks
the executable SHA-256 for build 102405. Keep the original Data directory
and Startup.ini. No game files belong in Git.

The tested environment is Windows with Python 3.12, WSL 2 distribution
`Ubuntu` (25.04 amd64), Python 3.13 in WSL, bubblewrap, Mesa software GL,
XKB data and the matching Linux Rust build prerequisites. The Linux script
needs Python 3.11+, curl, dpkg, current apt package metadata and a writable
QA directory. In an Ubuntu shell at the checkout root, run

```sh
bash scripts/prepare_vg_desktop.sh
```

This unpacks checked Ubuntu packages and a pinned WineHQ build under
`/opt/oh-vg-qa`. It also builds the Linux server with the lockfile. To reuse
an existing build, set `VG_QA_SERVER` to its absolute Linux path when preparing.
After server edits, stop the desktop and repeat preparation to refresh the
binary. For a user-owned directory, set `VG_QA_HOME` to an absolute Linux
path during preparation and pass that same path via `--home PATH` before
each CLI subcommand. No system Wine installation is required.

## Exercise the client from PowerShell

```powershell
python scripts/vg_desktop.py start --defer
python scripts/vg_desktop.py status
python scripts/vg_desktop.py shot target/before.png
```

A running process can still be initializing Wine. On the test machine it
took roughly 30 seconds for the first dialog. With `--defer`, wait for a
screenshot showing **Retry**. Then run

```powershell
python scripts/vg_desktop.py connect
python scripts/vg_desktop.py click 680 390
python scripts/vg_desktop.py shot target/after.png
python scripts/vg_desktop.py logs
python scripts/vg_desktop.py stop
```

Plain `start` launches both processes immediately. `run` keeps the supervisor
in the foreground. A single QA directory owns at most one instance. Stopping
or closing the client discards the server database, profile, certificates
and Wine prefix. The desktop also stops after 15 minutes without a control
request. Reading `logs` does not extend that deadline.

| Command | Meaning |
| --- | --- |
| `move X Y`, `click X Y`, `right X Y` | Move or click on the guest screen. Coordinates start at the top left and end at (1023, 575). |
| `drag X Y X2 Y2` | Hold the left button through eight intermediate moves, then release. |
| `key q` | Send one of q, w, e, r, 1 through 6, escape, enter, space or tab. |
| `shot FILE.png` | Write the current 1024 × 576 frame. The destination directory must exist. |
| `logs` | Read input, bootstrap, RPC outcomes, queue transitions, match phases, first client opcodes per stream and client exit. Timestamps reflect when the controller observed an event. |

## Run the Windows client checks

After preparation, stop any previous desktop and run

```powershell
python scripts/check_windows_blitz.py --finish
python scripts/check_windows_blitz.py --mode 3v3
python scripts/check_windows_blitz.py --mode 5v5
python scripts/check_windows_blitz.py --mode practice
```

Each command starts a fresh offline guest and drives the 1024 × 576
English UI. Blitz is the default. Solo Bots selects Very Easy. Practice
launches directly from Play. The check tries Amael first. If a bot has
reserved that card, it tries Celeste, Joule, Lorelai and Baptiste in order.
The first `0x0463` ends draft input. The check then waits for the
scene, chooses a build, upgrades B, moves, aims a point ability and
sends the Vision quick message. It checks the queue, control stream,
13 first-message lengths and the server's acceptance of the quick message.
With `--finish` a bot game also waits for results, clicks Finish and
requires a successful `notifyExitPostMatch`. Practice has no scoreboard
check. Each run saves PNGs and a filtered timeline under
`target/windows-<mode>/<timestamp>` and stops its own desktop.

The check saves a roster frame during loading. Build selection, the B upgrade
and Finish each get up to three clicks with a screenshot before each attempt.
The first matching client message or post-match RPC ends the retries. A client
exit fails the run. If the guest has written a minidump, the controller reports
the exception code and, for a fault inside Vainglory.exe, the relative image
offset. The disposable filesystem keeps paths and the dump out of the timeline.

The check uses coordinates specific to this client and guest layout.
Inspect the screenshots alongside the timeline. This is an opt-in local
check that needs the Windows game files. CI runs the fixture tests only.

## Isolation and evidence

Bubblewrap creates fresh process, mount and network namespaces. Xvfb has
its own display and no TCP listener. The game and bundle are read-only.
Only the private control directory is shared writable with the guest. The
controller accepts a fixed command set over a filesystem Unix socket. There
is no external network interface. The guest maps its built-in bootstrap
name to loopback, where OpenHalcyon serves HTTP port 80. The port binding
capability is scoped to this namespace. Host DNS and hosts files are untouched.
Do not enter account credentials. All sessions start with a new local guest.

The server defaults to `android-147219`. This harness selects
`client_build = "windows-102405"` in its temporary server.toml. Windows
accepts the local bootstrap authority and submits a guest request matching
the 13-position arity, game name and revision checks. The Windows profile
uses server start time as a fallback cohort because local accounts lack a
creation timestamp. Buff and season manifests use string-valued responses.
The controller exports no RPC parameters, tokens or response bodies.

### Native mastery and inventory contracts

The old menu crash happened after a successful `getHeroMastery`. The
Windows reader at image-relative offset `0x5A5540` iterates the object in
`returnValue` as a map of players. Each value contains a `heroes` object
keyed by hero ID. Each hero record contains an integer `mastery`. Including
profile scalars next to the players caused the reader to look up `heroes`
on a scalar and exit. A new guest now gets one player keyed by the session
player UUID with an empty heroes object. Android 147219 also walks the
player map. Its local match history, if present, belongs inside a player
record.

The two builds also agree on the following inventory projections.
Windows offsets below are relative to the image base.

| Windows reader | Native response |
| --- | --- |
| `0x5A3680` | `player_global_loadout` groups items under `hat`, `charm` and `social_ping_pack`. Each item has an `equipped` boolean and a metadata object. |
| `0x5AD3C0` | `ownedCards` is an array of records with a string `cardID` and numeric `amount`. |
| `0x5A92F0` | `skins` maps skin keys to `owned` and `blueprintsOwned` booleans. `currencies` is an object. `skinTierValues` is an array. |

The three built-in blueprint associations and whole-pack emoji grants
are local inventory policy. The service returns an empty tier array
until prices by rarity are independently verified. The fixture tests
exercise purchases, equipment changes and two-player isolation.

An unmodified Windows 102405 guest reached the menu and completed a local
Solo Bots Blitz match. The control stream included lock-in (`0x0463`),
scene request and confirmation (`0x046E`, `0x0471`), build selection
(`0x0485`), skill upgrade (`0x0436`), movement (`0x03F4`), point cast
(`0x0412`), attack targeting (`0x0424`) and item purchase (`0x0439`).
The match reached `post_match` and returned to the menu. This verifies
the full Blitz flow for one guest.

The same Windows build reached play on `solo_bots` (Fold),
`5v5_bots_solo` (Rise) and `5v5_practice`. Practice showed a single
loading portrait and one hero on the Rise map. Its wire roster keeps
the standard 16 slots with the unused entries empty. The checks cover
early play in these modes. They do not establish post-match behavior
for every queue or validate every hero on a live client.

For independent offline checks, use the following with your own extracted
data and VGR chunk directory.

```sh
python scripts/compare_windows_cff.py --windows "$PC/Data" --android "$OBB"
cargo run --locked -p halcyon-protocol --example windows_action_inventory -- "$PC/Vainglory.exe" "$VGR"
```

The first compares CFF containers. The second relates class names to the
opcode catalog and replay body widths. Neither establishes Windows wire
equivalence by itself.
