"""Run the Windows 4.13 client against a disposable, offline OpenHalcyon instance."""

import argparse
import hashlib
import os
from pathlib import Path
import re
import socket
import struct
import subprocess
import sys
import time
import zlib

SCRIPT = Path(__file__).resolve()
CLIENT = SCRIPT.parent.parent.parent / "vg/windows-4.13.0/unpacked/Vainglory"
CLIENT_HASH = "659f9eed557a426db57554d2a768efe34ba9fe02ba1085d77db64390b0d92642"
HOME = os.environ.get("VG_QA_HOME", "/opt/oh-vg-qa")
WIDTH, HEIGHT = 1024, 576
KEYS = {"escape": "Escape", "enter": "Return", "space": "space", "tab": "Tab"}
KEYS.update({k: k for k in "qwer123456"})
POINTER = ("move", "click", "right", "drag")
ACTIONS = ("status", "connect", "logs", "stop", "shot", "key", *POINTER)
IDLE_SECONDS = 15 * 60
SOCKET = "desktop.sock"


def input_args(words: list[str]) -> list[str]:
    """Translate only game inputs. No shell, command chaining or window selectors."""
    if len(words) == 2 and words[0] == "key" and words[1] in KEYS:
        return ["key", KEYS[words[1]]]
    if not words or words[0] not in POINTER:
        raise ValueError("unknown action or key")
    op, *coords = words
    if len(coords) != (4 if op == "drag" else 2):
        raise ValueError("expected X Y or drag X Y X2 Y2")
    for value, limit in zip(coords, (WIDTH, HEIGHT) * 2):
        if not re.fullmatch("[0-9]{1,4}", value) or int(value) >= limit:
            raise ValueError(f"expected a pixel within {WIDTH}x{HEIGHT}")
    x, y, *end = map(int, coords)
    args = ["mousemove", str(x), str(y)]
    if op == "move":
        return args
    button = "3" if op == "right" else "1"
    args += ["sleep", "0.05", "mousedown", button, "sleep", "0.12"]
    if op == "drag":
        for step in range(1, 9):
            dx = x + (end[0] - x) * step // 8
            dy = y + (end[1] - y) * step // 8
            args += ["mousemove", str(dx), str(dy), "sleep", "0.04"]
    return args + ["mouseup", button]


def frame_png(data: bytes) -> bytes:
    """Read Xvfb's fixed XWD v7 TrueColor screen without using a desktop grab API."""
    stride = WIDTH * 4
    header_size, colors = 160, 256
    start = header_size + colors * 12
    if len(data) != start + stride * HEIGHT or struct.unpack_from(">20I", data) != (
        header_size,
        7,
        2,
        24,
        WIDTH,
        HEIGHT,
        0,
        0,
        32,
        0,
        32,
        32,
        stride,
        4,
        0xFF0000,
        0xFF00,
        0xFF,
        8,
        colors,
        colors,
    ):
        raise ValueError("unexpected or incomplete Xvfb framebuffer")
    rgb = bytearray(WIDTH * HEIGHT * 3)
    for channel in range(3):
        rgb[channel::3] = data[start + 2 - channel :: 4]
    row = WIDTH * 3
    lines = b"".join(b"\0" + rgb[i : i + row] for i in range(0, len(rgb), row))

    def chunk(tag, payload):
        return (
            struct.pack(">I", len(payload))
            + tag
            + payload
            + struct.pack(">I", zlib.crc32(tag + payload))
        )

    header = struct.pack(">2I5B", WIDTH, HEIGHT, 8, 2, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(lines, 2))
        + chunk(b"IEND", b"")
    )


# Only the selected fields may leave the guest. In particular, never copy
# whole queue or room lines (they contain identifiers and snapshot versions).
EVENTS = (
    (
        re.compile(
            r"\bgame spawn template=[0-9]{1,10} skin=0x[0-9A-F]{8} actor=[0-9]{1,10}\b"
        ),
        r"\g<0>",
    ),
    (
        re.compile(
            r'\bCE (?:bootstrap revision=[0-9]{1,10}|RPC method="[A-Za-z0-9_]{1,80}" success=(?:true|false))\b'
        ),
        r"\g<0>",
    ),
    (
        re.compile(
            r"\bopenhalcyon::ce_queue: CE queue (?:response|notification) constructed .*?"
            r'\bstate="(pending_auto|match_pending|matched_partners|playing|spectating|post_match)" '
            r".*?\bhas_endpoint=(true|false)\b"
        ),
        r"CE queue state=\1 has_endpoint=\2",
    ),
    # tracing-subscriber prints the room's `message` field as unquoted text.
    (
        re.compile(
            r"\bhalcyon_game::room::state: room event room=\S+ kind=PhaseChanged "
            r"(allocated|hero_select|loading|running|ending|ended)\b"
        ),
        r"game phase=\1",
    ),
    (
        re.compile(
            r"\bhalcyon_game::room::state: room event room=\S+ kind=Connection "
            r"Authenticated channel=(Control|Game)\b"
        ),
        r"game connected channel=\1",
    ),
    (
        re.compile(
            r"\bhalcyon_game::room::state: room event room=\S+ kind=Protocol Hero locked\b"
        ),
        "game hero locked",
    ),
    # The room reports each new client opcode once per stream, capped at 32.
    (
        re.compile(
            r"\bopenhalcyon::client_message: first client message "
            r'queue="([a-z0-9_]{1,48})" channel=(Control|Game) '
            r"opcode=(0x[A-F0-9]{4}) body_bytes=([0-9]{1,10})\b"
        ),
        r"game shape queue=\1 channel=\2 opcode=\3 body_bytes=\4",
    ),
    (
        re.compile(
            r"\bopenhalcyon::client_message: hud quick message "
            r"selector=(Selector[012]|RecommendItem|ItemCooldown|AbilityCooldown|"
            r"Missing|NotReady|Together|Careful|Teamfight|"
            r"Vision|NeedHelp|OnMyWay|Sorry|DontGiveUp|GoodLuck|GoodGame|Unknown) "
            r"outcome=(Accepted|RateLimited|ActorMismatch|Unsupported|InvalidOperands|Unavailable)\b"
        ),
        r"game quick selector=\1 outcome=\2",
    ),
    (
        re.compile(
            r"\bhalcyon_game::room::state: room event room=\S+ kind=Protocol "
            r"First client message of this type channel=(Control|Game) "
            r'.*?\bopcode: "(0x[A-F0-9]{4})"'
        ),
        r"game first client opcode=\2 channel=\1",
    ),
    (
        re.compile(
            r"\bopenhalcyon::game_stream: authenticated game stream ended .*?"
            r"\bphase=(Allocated|HeroSelect|Loading|Running|Ending|Ended) tick=([0-9]{1,20}) "
            r"reason=(PeerEof|ReadFailure|WriteDrained|WriteFailure|Backpressure|PeerWatchClosed|"
            r"RoomStopped|FinalWriteDrained|FinalWriteFailure)\b"
        ),
        r"game stream ended phase=\1 tick=\2 reason=\3",
    ),
)
SERVICE_LOG = Path("/tmp/ce.log")


def observations(lines):
    for line in lines:
        plain = re.sub(r"\x1b\[[0-9;]*m", "", line)
        for pattern, template in EVENTS:
            if event := pattern.search(plain):
                yield event.expand(template)
                break


def launch(*args, output=subprocess.DEVNULL, **kwargs):
    return subprocess.Popen(
        args,
        stdin=subprocess.DEVNULL,
        stdout=output,
        stderr=subprocess.STDOUT,
        **kwargs,
    )


def start_server():
    instance = Path("/tmp/instance")
    binary = "/bundle/openhalcyon"
    subprocess.run(
        [binary, "init", "--dir", instance, "--host", "127.0.0.1"],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        timeout=30,
        check=True,
    )
    config = instance / "server.toml"
    text = config.read_text()
    for source, dest in (
        ("0.0.0.0", "127.0.0.1"),
        (":8080", ":80"),
    ):
        if source not in text:
            raise RuntimeError(f"unexpected server defaults, missing {source}")
        text = text.replace(source, dest)
    config.write_text(text)
    with SERVICE_LOG.open("wb") as output:
        server = launch(
            binary,
            "serve",
            "--config",
            config,
            output=output,
            env=dict(
                os.environ,
                RUST_LOG=(
                    "warn,openhalcyon::application=info,halcyon_ce_platform::rpc::dispatch=debug,"
                    "openhalcyon::ce_queue=debug,halcyon_game::room::state=debug,"
                    "openhalcyon::game_stream=debug,openhalcyon::client_message=debug,"
                    "openhalcyon::scene_spawn=debug"
                ),
            ),
        )
    for _ in range(100):
        if server.poll() is not None:
            break
        if b"starting listeners" in SERVICE_LOG.read_bytes():
            return server
        time.sleep(0.05)
    raise RuntimeError("OpenHalcyon listeners did not start")


def crash_summary(stream):
    """Extract only the exception code and in-image offset from a guest minidump."""
    header = stream.read(32)
    if len(header) != 32 or header[:4] != b"MDMP":
        return None
    count, directory = struct.unpack_from("<II", header, 8)
    if not 0 < count <= 128:
        return None
    stream.seek(directory)
    directory = stream.read(12 * count)
    if len(directory) != 12 * count:
        return None
    exception, image = None, None
    for kind, size, offset in struct.iter_unpack("<III", directory):
        if kind == 6 and size >= 32:  # MINIDUMP_EXCEPTION_STREAM
            stream.seek(offset)
            data = stream.read(32)
            if len(data) == 32:
                exception = struct.unpack_from("<8xI12xQ", data)
        elif kind == 4 and size >= 112:  # MINIDUMP_MODULE_LIST
            stream.seek(offset)
            data = stream.read(min(size, 4 + 512 * 108))
            if len(data) < 4:
                continue
            modules = min(struct.unpack_from("<I", data)[0], (len(data) - 4) // 108)
            for i in range(modules):
                base, length, name = struct.unpack_from("<QI8xI", data, 4 + 108 * i)
                stream.seek(name)
                prefix = stream.read(4)
                if len(prefix) != 4:
                    continue
                n = struct.unpack("<I", prefix)[0]
                if n > 2048 or n % 2:
                    continue
                raw = stream.read(n)
                if len(raw) != n:
                    continue
                path = raw.decode("utf-16-le", errors="replace").replace("\\", "/")
                if path.split("/")[-1].casefold() == "vainglory.exe":
                    image = base, length
                    break
    if exception is None:
        return None
    code, pc = exception
    result = f"client exception code=0x{code:08X}"
    if image and image[0] <= pc < image[0] + image[1]:
        result += f" image_rva=0x{pc - image[0]:X}"
    return result


def desktop(defer):
    """Only called as /qa.py in the private mount, PID and network namespaces."""
    if (
        SCRIPT != Path("/qa.py")
        or os.environ.get("DISPLAY") != ":93"
        or socket.gethostname() != "vg-qa"
    ):
        raise RuntimeError("the controller needs its private X server")
    Path("/tmp/home").mkdir(mode=0o700)
    Path("/tmp/.X11-unix").mkdir(mode=0o1777)
    Path("/tmp/.X11-unix").chmod(0o1777)
    display = launch(
        "Xvfb",
        ":93",
        "-screen",
        "0",
        f"{WIDTH}x{HEIGHT}x24",
        "-nolisten",
        "tcp",
        "-fbdir",
        "/tmp",
        "-noreset",
    )
    frame = Path("/tmp/Xvfb_screen0")
    for _ in range(100):
        if frame.is_file() and Path("/tmp/.X11-unix/X93").exists():
            break
        time.sleep(0.05)
    else:
        raise RuntimeError("Xvfb did not start")
    server = None if defer else start_server()
    game = launch("nice", "-n", "8", "wine", "/game/Vainglory.exe", cwd="/game")
    started = last = time.monotonic()

    def trace(message):
        print(f"+{time.monotonic() - started:07.3f}s {message}", flush=True)

    trace("Windows 102405 started")
    emitted = 0

    def report():
        nonlocal emitted
        if SERVICE_LOG.is_file():
            with SERVICE_LOG.open("rb") as stream:
                stream.seek(emitted)
                for line in stream:
                    if not line.endswith(b"\n"):
                        break
                    for event in observations([line.decode(errors="replace")]):
                        trace(event)
                    emitted += len(line)

    try:
        with socket.socket(socket.AF_UNIX) as listener:
            listener.bind("/control/" + SOCKET)
            listener.listen(4)
            listener.settimeout(0.1)
            while time.monotonic() - last < IDLE_SECONDS:
                report()
                if game.poll() is not None:
                    if game.returncode:
                        for path in Path("/tmp/home").rglob("*.dmp"):
                            if not path.is_file() or path.is_symlink():
                                continue
                            try:
                                with path.open("rb") as dump:
                                    summary = crash_summary(dump)
                            except OSError:
                                continue
                            if summary:
                                trace(summary)
                    trace(f"client exited code={game.returncode}")
                    return
                if display.poll() is not None or (server and server.poll() is not None):
                    raise RuntimeError("Xvfb or OpenHalcyon exited")
                try:
                    conn, _ = listener.accept()
                except TimeoutError:
                    continue
                with conn:
                    conn.settimeout(10)
                    try:
                        raw = conn.makefile("rb").readline(128)
                        if not raw.endswith(b"\n"):
                            raise ValueError("invalid request")
                        words = raw.decode("ascii").split()
                        last = time.monotonic()
                        response = b"ok"
                        if words == ["stop"]:
                            conn.sendall(b"stopping")
                            trace("stopped by CLI")
                            return
                        if words == ["connect"]:
                            if not server:
                                server = start_server()
                                trace("local server started")
                            response = b"server running"
                        elif words == ["status"]:
                            state = "running" if server else "deferred"
                            response = f"running Windows 102405 {WIDTH}x{HEIGHT} server={state} uptime={int(last - started)}s".encode()
                        elif words == ["shot"]:
                            response = frame_png(frame.read_bytes())
                        else:
                            args = input_args(words)
                            trace("input " + " ".join(words))
                            subprocess.run(
                                ["xdotool", *args],
                                timeout=4,
                                check=True,
                                stdout=subprocess.DEVNULL,
                                stderr=subprocess.DEVNULL,
                            )
                        conn.sendall(response)
                    except (OSError, ValueError, subprocess.SubprocessError):
                        try:
                            conn.sendall(b"error: guest action failed")
                        except OSError:
                            pass
            trace("stopped after idle timeout")
    finally:
        report()


def supervisor(home, client, defer):
    import fcntl

    if not home.is_absolute():
        raise ValueError("expected an absolute Linux QA directory")
    os.umask(0o077)
    bundle = home / "bundle"
    if not (bundle / "openhalcyon").is_file():
        raise RuntimeError(
            "prepare the Linux bundle with scripts/prepare_vg_desktop.sh"
        )
    with (client / "Vainglory.exe").open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != CLIENT_HASH:
            raise RuntimeError("expected unmodified Windows 4.13 build 102405")
    control = home / "control"
    control.mkdir(mode=0o700, exist_ok=True)
    with (home / "desktop.lock").open("w") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise RuntimeError("desktop already running") from None
        endpoint = control / SOCKET
        endpoint.unlink(missing_ok=True)
        hosts = home / "guest.hosts"
        hosts.write_text("127.0.0.1 localhost vg-qa preauth.superevil.net\n")
        # Xvfb needs the absolute /usr/bin/xkbcomp. Keep distribution binaries at /bin.
        args = [
            "bwrap",
            "--unshare-all",
            "--new-session",
            "--die-with-parent",
            "--clearenv",
            "--hostname",
            "vg-qa",
            "--cap-drop",
            "ALL",
            "--cap-add",
            "CAP_NET_BIND_SERVICE",
        ]
        mounts = [
            ("--ro-bind", "/usr", "/usr"),
            ("--tmpfs", "/usr/bin"),
            ("--ro-bind", "/usr/bin", "/bin"),
            ("--symlink", "usr/sbin", "/sbin"),
            ("--symlink", "usr/lib", "/lib"),
            ("--symlink", "usr/lib64", "/lib64"),
            ("--proc", "/proc"),
            ("--dev", "/dev"),
            ("--tmpfs", "/dev/shm"),
            ("--tmpfs", "/tmp"),
            ("--ro-bind", bundle, "/bundle"),
            ("--ro-bind", bundle / "usr/bin/xkbcomp", "/usr/bin/xkbcomp"),
            ("--ro-bind", hosts, "/etc/hosts"),
            ("--ro-bind", client, "/game"),
            ("--ro-bind", SCRIPT, "/qa.py"),
            ("--bind", control, "/control"),
        ]
        for mount in mounts:
            args.extend(mount)
        for item in (
            "ld.so.cache",
            "fonts",
            "alternatives",
            "passwd",
            "group",
            "nsswitch.conf",
            "localtime",
        ):
            args.extend(["--ro-bind", "/etc/" + item, "/etc/" + item])
        for key, value in {
            "HOME": "/tmp/home",
            "LANG": "C.UTF-8",
            "DISPLAY": ":93",
            "PATH": "/bundle/opt/wine-devel/bin:/bundle/usr/bin:/bin",
            "LD_LIBRARY_PATH": "/bundle/usr/lib/x86_64-linux-gnu",
            "LIBGL_ALWAYS_SOFTWARE": "1",
            "LP_NUM_THREADS": "3",
            "WINEPREFIX": "/tmp/home/prefix",
            "WINEDLLOVERRIDES": "mscoree,mshtml=",
        }.items():
            args.extend(["--setenv", key, value])
        args.extend(["--chdir", "/tmp", "--", "/bin/python3", "-I", "/qa.py", "_guest"])
        if defer:
            args.append("--defer")
        try:
            with (home / "last.log").open("wb") as output:
                subprocess.run(
                    args,
                    check=True,
                    stdin=subprocess.DEVNULL,
                    stdout=output,
                    stderr=subprocess.STDOUT,
                )
        finally:
            endpoint.unlink(missing_ok=True)


def send(home, words):
    with socket.socket(socket.AF_UNIX) as peer:
        peer.settimeout(15)
        peer.connect(str(home / "control" / SOCKET))
        peer.sendall((" ".join(words) + "\n").encode("ascii"))
        with peer.makefile("rb") as stream:
            reply = stream.read(WIDTH * HEIGHT * 4)
    if not reply or reply.startswith(b"error:"):
        raise RuntimeError("desktop did not complete action")
    return reply


def linux_path(path):
    path = path.resolve()
    if os.name != "nt":
        return str(path)
    if not re.fullmatch("[A-Za-z]:", path.drive):
        raise ValueError("expected a local Windows drive")
    return f"/mnt/{path.drive[0].lower()}/{path.relative_to(path.anchor).as_posix()}"


def command(home):
    if os.name == "nt":
        return [
            "wsl.exe",
            "-d",
            "Ubuntu",
            "--exec",
            "python3",
            linux_path(SCRIPT),
            "--home",
            home,
        ]
    return [sys.executable, str(SCRIPT), "--home", home]


def query(home, words):
    if os.name == "nt":
        return subprocess.check_output([*command(home), *words], timeout=25)
    return send(Path(home), words)


def start(home, client, defer):
    if not (client / "Vainglory.exe").is_file():
        raise ValueError(f"missing Vainglory.exe in {client}, use --client DIR")
    if subprocess.check_output([*command(home), "status"], timeout=15).startswith(
        b"running "
    ):
        raise RuntimeError("desktop already running")
    cmd = [*command(home), "run", "--client", linux_path(client)]
    if defer:
        cmd.append("--defer")
    options = (
        {"creationflags": subprocess.CREATE_NO_WINDOW}
        if os.name == "nt"
        else {"start_new_session": True}
    )
    process = launch(*cmd, **options)
    deadline = time.monotonic() + 45
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise RuntimeError(
                "could not start desktop, see logs or use run in the foreground"
            )
        try:
            probe = subprocess.run(
                [*command(home), "status"], capture_output=True, timeout=10
            )
            if probe.stdout.startswith(b"running ") and process.poll() is None:
                print(probe.stdout.decode().strip())
                return
        except subprocess.TimeoutExpired:
            pass
        time.sleep(0.25)
    raise RuntimeError("startup timed out, check status and logs")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--home", default=HOME, help="absolute Linux QA directory")
    sub = parser.add_subparsers(dest="action", required=True)
    for name in ("start", "run"):
        p = sub.add_parser(
            name,
            help="start a private desktop"
            + (" in the foreground" if name == "run" else ""),
        )
        p.add_argument("--client", type=Path, default=CLIENT)
        p.add_argument(
            "--defer",
            action="store_true",
            help="wait for connect before starting the server",
        )
    for name in ACTIONS:
        p = sub.add_parser(name)
        if name in POINTER:
            p.add_argument("coords", nargs=4 if name == "drag" else 2)
        elif name == "key":
            p.add_argument("key", choices=KEYS)
        elif name == "shot":
            p.add_argument("output", type=Path, nargs="?")
    args = parser.parse_args()
    action, home = args.action, args.home
    if action == "start":
        return start(home, args.client, args.defer)
    if action == "run":
        if os.name == "nt":
            cmd = [*command(home), "run", "--client", linux_path(args.client)]
            return subprocess.call(cmd + (["--defer"] if args.defer else []))
        return supervisor(Path(home), args.client.resolve(), args.defer)
    words = [action]
    if action in POINTER or action == "key":
        words += args.coords if action in POINTER else [args.key]
        input_args(words)
    if action == "logs" and os.name != "nt":
        log = Path(home) / "last.log"
        print(
            log.read_text(errors="replace").strip() if log.is_file() else "no session"
        )
        return
    try:
        reply = query(home, words)
    except (ConnectionRefusedError, FileNotFoundError):
        if action not in ("status", "stop"):
            raise RuntimeError("desktop is stopped") from None
        reply = b"stopped"
    if action != "shot":
        print(reply.decode().strip())
    elif not reply.startswith(b"\x89PNG\r\n\x1a\n"):
        raise RuntimeError("invalid guest frame")
    elif args.output:
        args.output.write_bytes(reply)
        print(args.output.resolve())
    else:
        if sys.stdout.isatty():
            raise ValueError("pass an output .png path")
        sys.stdout.buffer.write(reply)


if __name__ == "__main__":
    try:
        if sys.argv[1:2] == ["_guest"]:
            desktop("--defer" in sys.argv)
        else:
            sys.exit(main())
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
