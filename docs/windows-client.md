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

## Check a skill's energy cost

[Windows 102405 panel values](windows-102405-cast-costs.tsv) cover the eleven
energy users in the three ARAL rosters. From the main menu choose Bag,
Heroes, then a hero portrait. Click A, B and ULT at the bottom of the detail
page and read the Energy Cost row from left to right. The table uses C for
ULT. Empty cells after the third ultimate rank are absent ranks. Zero is
an explicit price. Core Collapse and Dance of Leaves both show zero at rank
five. Energy costs can decrease at overdrive.

The last column identifies the original local PNG by SHA-256. Screenshots
remain outside the repository. New screenshots can have different hashes
because of cursor position and animation. The display provides a base
price by rank. Only a gameplay recording can show a particular server debit,
the effective talent, cancellation or follow-up action. A local guest can
also exercise the five difficulty buttons, which have no modifier text.

## Run the Windows client checks

After preparation, stop any previous desktop and run

```powershell
python scripts/check_windows_blitz.py --finish
python scripts/check_windows_blitz.py --mode 3v3
python scripts/check_windows_blitz.py --mode 3v3 --finish
python scripts/check_windows_blitz.py --mode 5v5
python scripts/check_windows_blitz.py --mode 5v5 --finish
python scripts/check_windows_blitz.py --mode practice
```

Each command starts a fresh offline guest and drives the 1024 × 576
English UI. Blitz is the default. Solo Bots selects Very Easy. Practice
launches directly from Play. The check tries Amael first. If a bot has
reserved that card, it tries Celeste, Joule, Lorelai and Baptiste in order.
The first `0x0463` ends draft input. The check then waits for the
scene, chooses a build, upgrades B, moves, aims a point ability and
sends the Vision quick message. It checks the queue, control stream,
13 common first-message lengths and the server's acceptance of the quick message.
Blitz selects the first unlocked talent before the build and requires a
six-byte `0x0484` body. The two pickers share a Select button.
Fold also clicks the recommended item once before leaving base. It waits
for a fourteenth control message, the `0x0439` purchase request with a
14-byte body, and saves `purchase.png`. The request confirms the input.
Check the inventory and gold in the frame for the result.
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

For `0x03F2` the timeline records the outgoing template, skin hash and actor
number. The 5v5 check verifies the two base shops and both river shops if
either river shop appears. It also checks the skin of each observed dragon.
With `--finish`, the final server tick determines whether both river shops,
Ghostwing and neutral Blackclaw must have appeared. A captured Blackclaw
depends on the match. The five-row scoreboard places Finish 50 pixels lower
than the three-row one in this guest layout.
These lines describe messages encoded by the server. Use subsequent client
input, a screenshot or a successful post-match return to confirm progress.

| Rise actor | Template | Skin hash |
| --- | --- | --- |
| Base shop, actors 6530 and 6531 | 329 | `B53588B5` |
| River shop, actors 6532 and 6533 | 330 | `C10B41DA` |
| Ghostwing, neutral Blackclaw, captured Blackclaw | 331, 332, 333 | `4DD5B7D0` |

Windows 102405 exited near four minutes when the river shop used the
base shop skin. Changing only the skin to `Structure_DefaultSkin` let
the match continue. The 19-byte lane-minion skin name also disagreed
with the 25-byte name allocated for captured Blackclaw, including the
terminator. All three dragon templates use `JungleMinion_DefaultSkin`.
An isolated server fixture scheduled those three declarations at 3, 6
and 9 seconds. The unmodified client then selected a build, upgraded B,
moved, cast and sent the Vision message. Normal matches retain the
9-minute and 15-minute neutral spawns and the capture-dependent descent.

The static shop and minimap IDs also stay reserved when the host creates
minions, wards or neutral camps. A reused ID can cause a movement packet
to address a shop even if a second declaration is missing. The VGR check
in `scripts/verify_wire_contract.py` checks both declarations and moves.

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

The harness uses the default dual-build configuration without setting
`client_build`. It leaves both native bootstrap URLs available. Windows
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

The same build completed a Very Easy `5v5_bots_solo` (Rise) match as
Celeste. The normal server declared both river shops at four minutes,
Ghostwing at nine minutes and neutral Blackclaw at fifteen minutes.
The scoreboard showed 29:31 and an 84–30 victory. The game stream
finished at tick 35,427 with `FinalWriteDrained`. One click on Finish
produced a successful `notifyExitPostMatch` and the menu reappeared.
There was no captured Blackclaw in this match. Its client check used
the separate early-spawn fixture above.

The `solo_bots` (Fold) run reached the 3v3 scoreboard at 10:31 with
a 9–18 defeat. During play the client sent a skill upgrade, movement,
a point cast and a Vision ping that the server accepted. The stream
drained at tick 12,629. Finish triggered a successful
`notifyExitPostMatch` and the guest returned to the menu.
In a second run the guest bought equipment, reached a 9–30 scoreboard
at 12:44 and returned to the menu after tick 15,289.

The client also reached early play on `5v5_practice`.
Practice showed a single loading portrait and one hero
on the Rise map. Its wire roster keeps the standard 16 slots with the
unused entries empty. Post-match behavior in other queues and full
hero coverage still require separate checks.

For independent offline checks, use the following with your own extracted
data and VGR chunk directory.

```sh
python scripts/compare_windows_cff.py --windows "$PC/Data" --android "$OBB"
cargo run --locked -p halcyon-protocol --example windows_action_inventory -- "$PC/Vainglory.exe" "$VGR"
```

The first compares CFF containers. The second relates class names to the
opcode catalog and replay body widths. Neither establishes Windows wire
equivalence by itself.
