"""Exercise the isolated Windows 102405 Solo Bots Blitz flow with a fresh guest."""

import argparse
from pathlib import Path
import subprocess
import sys
import time

import vg_desktop as desktop


def cli(*args):
    return subprocess.check_output(
        [sys.executable, str(desktop.SCRIPT), *map(str, args)],
        text=True,
        timeout=75,
    ).strip()


def expect(event, timeout=30, interval=0.5):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        lines = cli("logs")
        if "client exited" in lines:
            raise RuntimeError(f"client exited while waiting for {event}")
        if event in lines:
            print(event, flush=True)
            return
        time.sleep(interval)
    raise TimeoutError(f"timed out waiting for {event}")


def exercise(folder, finish):
    def shot(name):
        cli("shot", folder / f"{name}.png")

    def click(x, y):
        cli("click", x, y)
        time.sleep(0.8)

    expect('CE RPC method="getHeroMastery" success=true', 120)
    # RPC success precedes menu rendering. A broken response used to crash
    # here. Require the subsequent lobby, draft and in-game events as well.
    time.sleep(6)
    shot("menu")
    click(896, 524)  # Play
    click(662, 360)  # Solo Bots
    click(508, 311)  # Blitz
    click(512, 236)  # Very Easy
    expect("CE queue state=playing has_endpoint=true")
    expect("game phase=hero_select")
    expect("game first client opcode=0x045E")
    time.sleep(2)
    shot("draft")
    click(240, 480)  # Amael in the first laner slot
    click(513, 545)  # Lock in
    expect("game hero locked")
    expect("game phase=loading")
    expect("game first client opcode=0x046E", 150)
    expect("game first client opcode=0x0471")
    expect("game phase=running", 90)
    time.sleep(3)
    shot("spawn")
    click(958, 389)  # Select the recommended build
    expect("game first client opcode=0x0485")
    time.sleep(12)  # Let the preparation countdown finish
    click(514, 513)  # Upgrade B
    expect("game first client opcode=0x0436")
    cli("right", 896, 235)
    expect("game first client opcode=0x03F4")
    time.sleep(2)
    shot("move")
    click(515, 546)  # Aim B
    cli("move", 613, 325)
    shot("aim")
    # Software rendering can miss an entire click between frames. Retry
    # only the aim confirmation until the first point cast is observed.
    for attempt in range(3):
        click(613, 325)
        try:
            expect("game first client opcode=0x0412", 4)
            break
        except TimeoutError:
            if attempt == 2:
                raise
    shot("cast")
    if finish:
        expect("game phase=ended", timeout=390, interval=3)
        expect("CE queue state=post_match has_endpoint=false")
        time.sleep(12)  # Results appear after the end-of-match animation.
        shot("scoreboard")
        click(959, 388)  # Finish
        expect('CE RPC method="notifyExitPostMatch" success=true', 60)
        time.sleep(5)
        shot("returned")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--client", type=Path, default=desktop.CLIENT)
    parser.add_argument("--output", type=Path, default=Path("target/windows-blitz"))
    parser.add_argument(
        "--finish", action="store_true", help="wait for results and return to the menu"
    )
    args = parser.parse_args()
    folder = args.output / time.strftime("%Y%m%d-%H%M%S")
    folder.mkdir(parents=True)
    print(f"Evidence directory {folder.resolve()}", flush=True)
    # start refuses a concurrent desktop. Never stop someone else's session
    # on a failed start.
    print(cli("start", "--client", args.client), flush=True)
    try:
        exercise(folder, args.finish)
    finally:
        try:
            (folder / "session.log").write_text(cli("logs") + "\n", encoding="utf-8")
        finally:
            cli("stop")


if __name__ == "__main__":
    main()
