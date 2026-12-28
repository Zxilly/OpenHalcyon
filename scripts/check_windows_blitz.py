"""Exercise isolated Windows 102405 single-player queues with a fresh guest."""

import argparse
from pathlib import Path
import re
import subprocess
import sys
import time

import vg_desktop as desktop
from rise_entities import (
    NEUTRAL_DRAGON_SPAWN_S,
    RISE_BASE_SHOPS,
    RISE_RIVER_OPEN_S,
    RISE_RIVER_SHOPS,
    spawn_problem,
)

BOT_COLUMNS = {"5v5": 363, "blitz": 512, "3v3": 660}
GAME_TICK_HZ = 20
QUEUES = {
    "5v5": "5v5_bots_solo",
    "blitz": "blitz_bots_solo",
    "3v3": "solo_bots",
    "practice": "5v5_practice",
}

# First inbound bodies from the stock Windows 102405 control stream, after
# the two opcode bytes. Android receiver lengths describe the other direction.
BODY_BYTES = {
    0x0458: 6,
    0x046B: 6,
    0x045E: 14,
    0x0463: 6,
    0x045F: 6,
    0x046E: 6,
    0x0471: 6,
    0x0000: 6,
    0x0485: 6,
    0x0436: 6,
    0x03F4: 14,
    0x0412: 14,
    0x044F: 22,
}
MODE_BODY_BYTES = {
    "3v3": {**BODY_BYTES, 0x0439: 14},
    "blitz": {**BODY_BYTES, 0x0484: 6},
    "practice": {**BODY_BYTES, 0x0484: 6},
}


def verify_messages(log, mode):
    queue = QUEUES[mode]
    sizes = MODE_BODY_BYTES.get(mode, BODY_BYTES)
    seen = set()
    for match in re.finditer(
        r"game shape queue=(\w+) channel=(\w+) opcode=(0x[A-F0-9]{4}) body_bytes=(\d+)\b",
        log,
    ):
        actual, channel, code, size = match.groups()
        if actual != queue:
            raise RuntimeError(f"entered {actual}, expected {queue}")
        opcode = int(code, 16)
        if opcode in sizes:
            expected = sizes[opcode]
            if channel != "Control" or int(size) != expected:
                raise RuntimeError(
                    f"{code} got {channel} {size} bytes, expected Control {expected}"
                )
            seen.add(opcode)
    missing = [f"0x{op:04X}" for op in sizes if op not in seen]
    if missing:
        raise RuntimeError(f"{queue} missing measurements for {', '.join(missing)}")


def verify_rise_spawns(log, *, finished=False):
    seen = set()
    templates = set()
    for match in re.finditer(
        r"game spawn template=(\d+) skin=0x([0-9A-F]{8}) actor=(\d+)\b", log
    ):
        template, skin, actor = match.groups()
        actor = int(actor)
        if issue := spawn_problem(actor, int(template), int(skin, 16)):
            raise RuntimeError(f"Rise actor {actor} {issue}")
        seen.add(actor)
        templates.add(int(template))
    # Use the simulation clock. The guest can spend minutes in loading or
    # in the post-match screen, and a captured Blackclaw is never mandatory.
    elapsed = 0
    if finished:
        end = re.search(r"game stream ended phase=Ended tick=(\d+)\b", log)
        if not end:
            raise RuntimeError("missing final Rise stream tick")
        elapsed = int(end[1]) / GAME_TICK_HZ
    expected = RISE_BASE_SHOPS
    if elapsed > RISE_RIVER_OPEN_S or seen & RISE_RIVER_SHOPS:
        expected = expected | RISE_RIVER_SHOPS
    if missing := expected - seen:
        raise RuntimeError(f"missing Rise shop actors {sorted(missing)}")
    for template, spawn in NEUTRAL_DRAGON_SPAWN_S.items():
        if elapsed > spawn and template not in templates:
            raise RuntimeError(f"missing Rise dragon {template} after {spawn}s")


def cli(*args):
    return subprocess.check_output(
        [sys.executable, str(desktop.SCRIPT), *map(str, args)],
        text=True,
        timeout=75,
    ).strip()


def expect(event, timeout=30, interval=0.5):
    deadline = time.monotonic() + timeout
    refresh = time.monotonic() + desktop.IDLE_SECONDS / 2
    while time.monotonic() < deadline:
        if time.monotonic() >= refresh:
            cli("status")
            refresh = time.monotonic() + desktop.IDLE_SECONDS / 2
        lines = cli("logs")
        if "client exited" in lines:
            raise RuntimeError(f"client exited while waiting for {event}")
        if event in lines:
            print(event, flush=True)
            return
        time.sleep(interval)
    raise TimeoutError(f"timed out waiting for {event}")


def lock_hero(shot, click):
    # A bot can reserve Amael before the draft appears. These five cards
    # have a point/direction B for the later 0412 probe. At most four
    # allied bots can occupy them, and the 102405 draft allows mirrors.
    choices = (
        ("Amael", 240, 480),
        ("Celeste", 703, 480),
        ("Joule", 550, 302),
        ("Lorelai", 240, 198),
        ("Baptiste", 393, 480),
    )
    for index, (name, x, y) in enumerate(choices):
        shot("draft" if index == 0 else f"draft-{name}")
        click(x, y)
        click(513, 545)
        try:
            expect("game first client opcode=0x0463", 5)
            return
        except TimeoutError:
            if index == len(choices) - 1:
                raise


def click_until_sent(shot, click, name, position, event, timeout=6):
    # The Rise spawn animation and software rendering can swallow clicks.
    # Stop as soon as the client sends the command. Never retry a disconnect.
    for attempt in range(3):
        shot(name if not attempt else f"{name}-{attempt}")
        click(*position)
        try:
            expect(event, timeout)
            return
        except TimeoutError:
            if attempt == 2:
                raise


def signal_vision(shot, click):
    # The client can miss the panel toggle or the selection on a slow frame.
    # Once the command is sent, a missing acknowledgement must surface.
    for attempt in range(3):
        click(1005, 14)
        shot(f"quick-panel-{attempt}")
        click(869, 210)
        try:
            expect("game first client opcode=0x044F", 5)
            break
        except TimeoutError:
            if attempt == 2:
                raise
    expect("game quick selector=Vision outcome=Accepted")
    shot("ping")


def exercise(folder, finish, mode):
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
    if mode == "practice":
        click(815, 242)
    else:
        click(662, 360)  # Solo Bots
        column = BOT_COLUMNS[mode]
        click(column, 309)
        click(column, 234)  # Very Easy appears under the selected mode
    expect("CE queue state=playing has_endpoint=true")
    expect("game phase=hero_select")
    expect("game first client opcode=0x045E")
    time.sleep(2)
    lock_hero(shot, click)
    expect("game phase=loading")
    time.sleep(3)
    shot("loading")
    time.sleep(12)
    shot("roster")
    expect("game first client opcode=0x046E", 150)
    expect("game first client opcode=0x0471")
    expect("game phase=running", 90)
    time.sleep(3)
    if mode in ("blitz", "practice"):
        # CE guest talents add a picker before the recommended build.
        # Both screens share the Select button. Require the talent request
        # before treating any click at that position as a build selection.
        for attempt in range(3):
            shot(f"talent-{attempt}")
            click(80, 292)
            click(958, 389)
            try:
                expect("game first client opcode=0x0484", 4)
                break
            except TimeoutError:
                if attempt == 2:
                    raise
    click_until_sent(
        shot, click, "spawn", (958, 389), "game first client opcode=0x0485"
    )
    time.sleep(12)  # Let the preparation countdown finish
    click_until_sent(
        shot, click, "upgrade-b", (514, 513), "game first client opcode=0x0436"
    )
    if mode == "3v3":
        # The recommended build offers an affordable component in base.
        # Never repeat a purchase while waiting for the server observation.
        click(1002, 510)
        expect("game first client opcode=0x0439", timeout=6)
        cli("move", 885, 187)
        shot("purchase")
    # The edge of the Rise platform can project onto scenery. Use a second
    # walkable location if the client never sent a move command.
    cli("right", 724, 216)
    try:
        expect("game first client opcode=0x03F4", 4)
    except TimeoutError:
        cli("right", 896, 235)
        expect("game first client opcode=0x03F4")
    time.sleep(2)
    shot("move")
    click(515, 546)  # Aim B
    cli("move", 613, 325)
    shot("aim")
    # Software rendering can miss either click between frames. Try the
    # confirmation twice before reopening the targeting reticle.
    for attempt in range(3):
        if attempt == 2:
            click(515, 546)
            cli("move", 613, 325)
        click(613, 325)
        try:
            expect("game first client opcode=0x0412", 4)
            break
        except TimeoutError:
            if attempt == 2:
                raise
    shot("cast")
    signal_vision(shot, click)
    verify_messages(cli("logs"), mode)
    if finish:
        expect("game phase=ended", timeout=390 if mode == "blitz" else 3600, interval=3)
        expect("CE queue state=post_match has_endpoint=false")
        time.sleep(12)  # Results appear after the end-of-match animation.
        click_until_sent(
            shot,
            click,
            "scoreboard",
            # Two extra rows place Finish lower on the Rise scoreboard.
            (959, 438) if mode == "5v5" else (959, 388),
            'CE RPC method="notifyExitPostMatch" success=true',
            timeout=20,
        )
        time.sleep(5)
        shot("returned")
    if mode == "5v5":
        verify_rise_spawns(cli("logs"), finished=finish)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--client", type=Path, default=desktop.CLIENT)
    parser.add_argument("--mode", choices=QUEUES, default="blitz")
    parser.add_argument("--output", type=Path)
    parser.add_argument(
        "--finish", action="store_true", help="wait for results and return to the menu"
    )
    args = parser.parse_args()
    if args.finish and args.mode == "practice":
        parser.error("practice has no timed scoreboard check")
    base = args.output or Path("target") / f"windows-{args.mode}"
    folder = base / time.strftime("%Y%m%d-%H%M%S")
    folder.mkdir(parents=True)
    print(f"Evidence directory {folder.resolve()}", flush=True)
    # start refuses a concurrent desktop. Never stop someone else's session
    # on a failed start.
    print(cli("start", "--client", args.client), flush=True)
    try:
        exercise(folder, args.finish, args.mode)
    finally:
        try:
            (folder / "session.log").write_text(cli("logs") + "\n", encoding="utf-8")
        finally:
            cli("stop")


if __name__ == "__main__":
    main()
