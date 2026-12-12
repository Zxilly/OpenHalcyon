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
| `logs` | Read the latest session timeline, including input, bootstrap revision, RPC outcomes and client exit. Timestamps reflect when the controller observed an event. |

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

In the tested run, clicking Retry produced the bootstrap request and
successful server responses for guest creation, session start and menu
requests. The stock executable then exited with code 5. A successful RPC
only proves the server accepted the request. Menu usability and in-match
Windows events remain unverified.

For independent offline checks, use the following with your own extracted
data and VGR chunk directory.

```sh
python scripts/compare_windows_cff.py --windows "$PC/Data" --android "$OBB"
cargo run --locked -p halcyon-protocol --example windows_action_inventory -- "$PC/Vainglory.exe" "$VGR"
```

The first compares CFF containers. The second relates class names to the
opcode catalog and replay body widths. Neither establishes Windows wire
equivalence by itself.
