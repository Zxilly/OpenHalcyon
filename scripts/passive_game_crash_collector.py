"""Long-lived, locked passive collector for this game's natural process exits."""
import collections
from datetime import datetime
import io
import json
import os
from pathlib import Path
import re
import subprocess
import threading
from tempfile import TemporaryDirectory
import time
import zipfile
import sqlite3
from PIL import Image

import adb_match_qa as qa
from native_replay_failure_context import guarded_ui_snapshot
from native_crash_evidence import (
    API_TRACE_ROOT, MAX_API_SUMMARY, MAX_API_TRACE, MAX_SDK_BYTES, NativeCrashes, NativeSpool,
    atomic_write, native_lines, report_lines, sdk_metadata, select_api_exit, tombstone_projection, ui_priority_active, verify_api_trace,
)

OUT = qa.ROOT / "passive-game-crashes-20261124"
active_observer = None
RECORD = re.compile(r"ApplicationExitInfo #\d+:(.*?)(?=\s*ApplicationExitInfo #\d+:|\Z)", re.S)
PID = re.compile(r"\bpid=(\d+)")
STAMP = re.compile(r"timestamp=([\d-]+ [\d:.]+)")
STATUS = re.compile(r"reason=(\d+).*?status=(\d+)", re.S)


def exits(text):
    found = []
    for body in RECORD.findall(text):
        pid, stamp, status = PID.search(body), STAMP.search(body), STATUS.search(body)
        if qa.PACKAGE in body and pid and stamp and status:
            found.append({"pid": pid.group(1), "time": stamp.group(1),
                          "reason": int(status.group(1)), "status": int(status.group(2))})
    return found


def matched(lines, pid, event_time=None):
    """Select victim-specific crash blocks, never writer PID or package alone."""
    victim = re.compile(r"(?<!\d)" + re.escape(str(pid)) + r"(?!\d)")
    threadtime = re.compile(r"^\d\d-\d\d\s+\d\d:\d\d:\d\d\.\d+\s+(\d+)\s+(\d+)\s+\w\s+([^:]+):")
    chosen = set()
    def in_window(line):
        if event_time:
            try:
                event = datetime.strptime(event_time, "%Y-%m-%d %H:%M:%S.%f")
                tick = datetime.strptime(str(event.year)+"-"+line[:18], "%Y-%m-%d %H:%M:%S.%f")
                return abs((tick-event).total_seconds()) <= 60
            except ValueError: return False
        return True
    for i, line in enumerate(lines):
        if not in_window(line): continue
        row = threadtime.match(line)
        if not row: continue
        writer, tag = row.group(1), row.group(3).strip()
        if (victim.search(line)
                and ((tag == "Zygote" and re.search(r"(?i)Process\s+" + re.escape(str(pid)) + r"\s+exited due to signal", line))
                     or (tag in {"ActivityManager", "libc"} and qa.PACKAGE in line
                         and re.search(r"(?i)fatal signal|process.*died", line)))):
            chosen.add(i)
        if tag == "ActivityManager" and "ANR in " + qa.PACKAGE in line:
            continuation = []
            for j in range(i, min(i+60, len(lines))):
                other = threadtime.match(lines[j])
                if in_window(lines[j]) and other and other.group(1) == writer and other.group(2) == row.group(2) and other.group(3).strip() == tag:
                    continuation.append(j)
                    if len(continuation) >= 12: break
            if any(re.search(r"(?i)\bPID:\s*" + re.escape(str(pid)) + r"(?!\d)", lines[j]) for j in continuation):
                chosen.update(continuation)
        if writer == str(pid) and tag in {"art", "AndroidRuntime", "libc", "ilmegacorp.game"} and re.search(r"(?i)JNI DETECTED ERROR|abort|fatal|backtrace|#\d\d pc",line):
            chosen.add(i)
            # ART writes multiline JNI diagnostics under the victim process PID.
            added = 0
            for j in range(i+1, min(i+100, len(lines))):
                following = threadtime.match(lines[j])
                if in_window(lines[j]) and following and following.group(1) == writer and following.group(2) == row.group(2) and following.group(3).strip() == tag:
                    chosen.add(j)
                    added += 1
                    if added >= 12: break
    selected = [lines[i] for i in sorted(chosen)]
    return list(dict.fromkeys(selected + native_lines(lines, pid, event_time))) if event_time else selected



def call(*args, timeout=20):
    return subprocess.check_output(["adb", "-s", qa.SERIAL, *args], timeout=timeout,
                                   stderr=subprocess.DEVNULL).decode("utf-8", "replace")


def safe_name(row):
    return row["time"].replace(" ", "_").replace(":", "-") + "-pid" + row["pid"]


def content_x_origin(image):
    """Locate the game's 90px letterbox; reject ambiguous or changed geometry."""
    from PIL import ImageStat
    if image.size != (2340, 1080):
        raise ValueError("unexpected game display size")
    left = max(ImageStat.Stat(image.crop((0, 150, 70, 930))).mean)
    right = max(ImageStat.Stat(image.crop((2270, 150, 2340, 930))).mean)
    if left < 3 and right > 9: return 90
    if right < 3 and left > 9: return 0
    raise ValueError("ambiguous game letterbox")


def merge_lines(path, lines):
    old = path.read_text(encoding="utf-8").splitlines() if path.exists() else []
    combined = list(dict.fromkeys(old + lines))
    if combined != old:
        atomic_write(path, "\n".join(combined) + "\n")


def app_reports(folder, row):
    """Inspect bounded SDK metadata; persist only attributed numeric native evidence."""
    clock_path = folder / "device-clock.txt"
    clock = clock_path.read_text(encoding="utf-8") if clock_path.is_file() else ""
    statuses = collections.Counter()
    locations = {}
    attributed = []
    for directory in ("ndk_crashes", "dumps", "exceptions"):
        base = "files/com.crittercism/" + directory
        try:
            listing = subprocess.run(
                ["adb", "-s", qa.SERIAL, "shell", "run-as", qa.PACKAGE, "ls", "-1", base],
                timeout=5, capture_output=True, text=True, encoding="utf-8", errors="replace",
            )
        except subprocess.SubprocessError:
            statuses["directory_unavailable"] += 1
            locations[directory] = "unavailable"
            continue
        if listing.returncode:
            error = listing.stderr.casefold()
            status = ("permission_denied" if "permission denied" in error or "not debuggable" in error
                      else "missing" if "no such file" in error else "unavailable")
            statuses["directory_" + status] += 1
            locations[directory] = status
            continue
        listing = listing.stdout
        locations[directory] = "listed" if listing.strip() else "empty"
        for name in listing.splitlines()[-8:]:
            if not re.fullmatch(r"[A-Za-z0-9._-]{1,150}", name) or name in (".", ".."):
                continue
            try:
                content = subprocess.check_output(
                    ["adb", "-s", qa.SERIAL, "exec-out", "run-as", qa.PACKAGE,
                     "head", "-c", str(MAX_SDK_BYTES + 1), base + "/" + name],
                    timeout=5, stderr=subprocess.DEVNULL,
                )
            except subprocess.SubprocessError:
                statuses["file_unavailable"] += 1
                continue
            metadata = sdk_metadata(content, row, clock)
            statuses[metadata["status"]] += 1
            if metadata["status"] == "attributed" and metadata not in attributed:
                attributed.append(metadata)
    counts = dict(statuses) if statuses else {"no_sdk_files": 1}
    output = folder / "sdk-native-metadata.json"
    if output.is_file():
        earlier = json.loads(output.read_text(encoding="utf-8"))
        attributed = earlier["attributed"] + [row for row in attributed if row not in earlier["attributed"]]
    atomic_write(output, json.dumps({"directories": locations, "observed_statuses": counts, "attributed": attributed}, indent=2) + "\n")


def private_bytes(relative, maximum):
    try:
        return subprocess.check_output(
            ["adb", "-s", qa.SERIAL, "exec-out", "run-as", qa.PACKAGE,
             "head", "-c", str(maximum + 1), relative],
            timeout=5, stderr=subprocess.DEVNULL,
        )
    except subprocess.SubprocessError:
        return b""


def collect_app_exit_history():
    summary = private_bytes(API_TRACE_ROOT + "summary.json", MAX_API_SUMMARY)
    candidates = sorted(OUT.glob("*/exit.json"))[-12:]
    for candidate in candidates:
        folder = candidate.parent
        clock = folder / "device-clock.txt"
        if not clock.exists():
            continue
        row = json.loads(candidate.read_text(encoding="utf-8"))
        output = folder / "app-exit-metadata.json"
        previous = json.loads(output.read_text(encoding="utf-8")) if output.is_file() else {}
        if previous.get("trace_verified"):
            continue
        evidence = select_api_exit(summary, row, clock.read_text(encoding="utf-8"))
        if previous.get("status") == "attributed" and evidence["status"] != "attributed":
            continue
        if evidence.get("trace_status") == "saved":
            trace = private_bytes(API_TRACE_ROOT + evidence["trace_file"], MAX_API_TRACE)
            evidence["trace_verified"] = verify_api_trace(trace, evidence)
            if evidence["trace_verified"]:
                evidence["trace_projection"] = tombstone_projection(trace, evidence)
            if evidence.get("trace_projection", {}).get("status") == "attributed" and os.environ.get("OH_NATIVE_REPLAY_RETAIN_API_TRACE") == "1":
                destination = folder / evidence["trace_file"]
                if not destination.exists():
                    with destination.open("xb") as handle:
                        handle.write(trace)
                        handle.flush()
                        os.fsync(handle.fileno())
                evidence["retained_local_trace"] = destination.name
        if evidence != previous:
            atomic_write(output, json.dumps(evidence, indent=2) + "\n")


def watch_app_exit_history(stop):
    pid = None
    checkpoints = collections.deque()
    while not stop.is_set():
        try:
            current = call("shell", "pidof", qa.PACKAGE, timeout=5).strip()
        except subprocess.SubprocessError:
            current = None
        now = time.monotonic()
        if current != pid:
            pid = current
            checkpoints.clear()
            if current:
                checkpoints.extend(now + delay for delay in (0, 5, 20, 60, 180))
        if checkpoints and checkpoints[0] <= now:
            checkpoints.popleft()
            try:
                collect_app_exit_history()
            except (OSError, ValueError) as error:
                print("APP_EXIT_HISTORY_RETRY", type(error).__name__, flush=True)
        stop.wait(5 if checkpoints else 25)



def inspect_report(report, folder, row):
    with zipfile.ZipFile(report) as archive:
        target = folder / "matched-report-diagnostic.txt"
        for item in archive.infolist():
            name = Path(item.filename).name.lower()
            if name.startswith("bugreport-") and name.endswith(".txt") and item.file_size <= 240_000_000:
                with archive.open(item) as stream:
                    lines = (line.rstrip("\n") for line in io.TextIOWrapper(stream, encoding="utf-8", errors="replace"))
                    merge_lines(target, native_lines(lines, row["pid"], row["time"]))
            elif (re.fullmatch(r"tombstone_\d+(?:\.txt)?", name)
                  or ("dropbox" in item.filename.lower() and name.endswith(".txt"))) and item.file_size <= 8_000_000:
                content = archive.read(item).decode("utf-8", "replace")
                merge_lines(target, report_lines(content.splitlines(), row["pid"], row["time"]))


def process_ui_command():
    """Run only an explicit local capture/tap request in the lock-owning process."""
    global active_observer
    request = OUT / "ui-request.json"
    if not request.exists(): return
    command = json.loads(request.read_text(encoding="utf-8"))
    label = command.get("id", "")
    if not re.fullmatch(r"[A-Za-z0-9_-]{1,80}", label):
        raise ValueError("invalid UI request id")
    result = {"id": label, "time": datetime.now().astimezone().isoformat(timespec="milliseconds")}
    if command.get("action") == "capture":
        data = subprocess.check_output(["adb", "-s", qa.SERIAL, "exec-out", "screencap", "-p"], timeout=15)
        path = OUT / ("ui-" + label + ".png")
        path.write_bytes(data)
        result["capture"] = path.name
    elif command.get("action") == "game-status":
        try: result["pid"] = call("shell", "pidof", qa.PACKAGE).strip()
        except subprocess.SubprocessError: result["pid"] = ""
        result["exit_info"] = exits(call("shell", "dumpsys", "activity", "exit-info", qa.PACKAGE))
    elif command.get("action") == "tap":
        x, y = command.get("x"), command.get("y")
        if type(x) is not int or type(y) is not int or not (0 <= x < 2340 and 0 <= y < 2340):
            raise ValueError("invalid tap coordinates")
        call("shell", "input", "tap", str(x), str(y))
        result.update(x=x, y=y)
    elif command.get("action") == "scroll-down":
        call("shell", "input", "swipe", "540", "1900", "540", "700", "400")
    elif command.get("action") == "scroll-landscape":
        call("shell", "input", "swipe", "1200", "980", "1200", "400", "400")
    elif command.get("action") == "scroll-landscape-up":
        call("shell", "input", "swipe", "1200", "400", "1200", "980", "400")
    elif command.get("action") == "back":
        call("shell", "input", "keyevent", "4")
    elif command.get("action") == "inspect-dialog":
        call("shell", "uiautomator", "dump", "/sdcard/Download/000-OpenHalcyon/window.xml", timeout=30)
        result["ui"] = call("shell", "cat", "/sdcard/Download/000-OpenHalcyon/window.xml", timeout=30)
        call("shell", "rm", "/sdcard/Download/000-OpenHalcyon/window.xml", timeout=30)
    elif command.get("action") == "search-replay-bundle":
        call("shell", "input", "text", "f4faff7c-generated-blitz")
    elif command.get("action") == "prepare-replay-download":
        call("shell", "mkdir", "-p", "/sdcard/Download/000-OpenHalcyon")
        result["push"] = call("push", str(qa.ROOT / "f4faff7c-generated-blitz.ohreplay.zip"), "/sdcard/Download/000-OpenHalcyon/1.ohreplay.zip", timeout=120).strip()
    elif command.get("action") == "prepare-linear-download":
        import hashlib
        source = qa.ROOT / "f4faff7c-generated-blitz-linear.ohreplay.zip"
        expected = "6b65b62f85625d21691ad75c0408c1b6d1d248e58245ff3d5dda2f4e39b393a8"
        if hashlib.sha256(source.read_bytes()).hexdigest() != expected:
            raise ValueError("unexpected linear archive hash")
        path = "/sdcard/Download/000-OpenHalcyon/2.ohreplay.zip"
        result["push"] = call("push", str(source), path, timeout=120).strip()
        result["sha256"] = call("shell", "sha256sum", path).split()[0]
        result["size"] = call("shell", "stat", "-c", "%s", path).strip()
        if result["sha256"] != expected:
            raise ValueError("linear archive device hash mismatch")
    elif command.get("action") == "stage-job-file":
        import hashlib
        source = Path(command["source"]).resolve(strict=True)
        expected = command["sha256"].lower()
        if not re.fullmatch(r"[0-9a-f]{64}", expected) or hashlib.sha256(source.read_bytes()).hexdigest() != expected:
            raise ValueError("job archive hash mismatch")
        path = "/sdcard/Download/000-OpenHalcyon/" + expected + ".zip"
        call("shell", "mkdir", "-p", "/sdcard/Download/000-OpenHalcyon")
        exists = subprocess.run(["adb", "-s", qa.SERIAL, "shell", "test", "-e", path], timeout=20, capture_output=True)
        if exists.returncode not in (0, 1):
            raise ValueError("could not check staged path")
        marker = OUT / ("staged-owned-" + expected)
        reusable = (command.get("reuse_verified") is True and marker.is_file()
                    and marker.read_text(encoding="ascii") == path)
        if exists.returncode == 0 and not reusable:
            raise ValueError("staged path already exists; refusing overwrite")
        if exists.returncode == 1:
            call("push", str(source), path, timeout=120)
        result["sha256"] = call("shell", "sha256sum", path).split()[0]
        result["filename"] = expected + ".zip"
        if result["sha256"] != expected:
            raise ValueError("device archive hash mismatch")
        result["owned_by_this_job"] = exists.returncode == 1
        if result["owned_by_this_job"]:
            marker.write_text(path, encoding="ascii")
    elif command.get("action") == "remove-job-file":
        expected = command.get("sha256", "").lower()
        if not re.fullmatch(r"[0-9a-f]{64}", expected):
            raise ValueError("invalid staged archive hash")
        path = "/sdcard/Download/000-OpenHalcyon/" + expected + ".zip"
        marker = OUT / ("staged-owned-" + expected)
        if not marker.exists() or marker.read_text(encoding="ascii") != path:
            raise ValueError("no ownership record for staged file")
        try:
            actual = call("shell", "sha256sum", path).split()[0]
        except subprocess.CalledProcessError:
            actual = None
        if actual is None:
            result["removed"] = False
        elif actual != expected:
            raise ValueError("staged file changed; refusing removal")
        else:
            call("shell", "rm", path)
            result["removed"] = True
    elif command.get("action") == "check-replay-download":
        path = "/sdcard/Download/000-OpenHalcyon/1.ohreplay.zip"
        result["stat"] = call("shell", "stat", "-c", "%s", path).strip()
        result["sha256"] = call("shell", "sha256sum", path).split()[0]
    elif command.get("action") == "scan-replay-download":
        result["scan"] = call("shell", "am", "broadcast", "-a", "android.intent.action.MEDIA_SCANNER_SCAN_FILE", "-d", "file:///sdcard/Download/000-OpenHalcyon/1.ohreplay.zip", timeout=30).strip()
    elif command.get("action") == "install-replay-candidate":
        candidate = qa.ROOT / "VaingloryCE-OpenHalcyon-ReplayCacheDiagnostics1124.apk"
        import hashlib
        digest = hashlib.sha256(candidate.read_bytes()).hexdigest()
        if digest != "ff10bcebe71713b023b2151ffe023a51bb465cea69e17e8e59a5a69b3002c6e6":
            raise ValueError("unexpected candidate hash")
        result["install"] = call("install", "-r", str(candidate), timeout=180).strip()
    elif command.get("action") == "launch-replay-picker":
        result["launch"] = call("shell", "am", "start", "-n", "com.superevilmegacorp.game/org.openhalcyon.replay.ReplayPickerActivity", timeout=30).strip()
    elif command.get("action") == "launch-game":
        result["launch"] = call("shell", "am", "start", "-n", qa.ACTIVITY, timeout=30).strip()
    elif command.get("action") == "fresh-game-session":
        if active_observer is not None and not active_observer.is_set():
            raise ValueError("an observer is still running")
        dbpath = qa.ROOT.parent / "platform.sqlite"
        with sqlite3.connect(dbpath.as_uri() + "?mode=ro", uri=True, timeout=3) as db:
            if db.execute("select 1 from matches where phase not in ('finished','aborted') limit 1").fetchone():
                raise ValueError("host has an active match")
        try: result["previous_pid"] = call("shell", "pidof", qa.PACKAGE).strip()
        except subprocess.SubprocessError: result["previous_pid"] = ""
        result["intentional_restart"] = True
        result["stopped_at"] = datetime.now().astimezone().isoformat(timespec="milliseconds")
        call("shell", "am", "force-stop", qa.PACKAGE, timeout=30)
        result["launch"] = call("shell", "am", "start", "-n", qa.ACTIVITY, timeout=30).strip()
        result["pid"] = ""
        for _ in range(20):
            try: result["pid"] = call("shell", "pidof", qa.PACKAGE).strip()
            except subprocess.SubprocessError: pass
            if result["pid"]: break
            time.sleep(.5)
        if not result["pid"] or result["pid"] == result["previous_pid"]:
            raise ValueError("fresh game process not established")
    elif command.get("action") == "push-replay-bundle":
        bundle = qa.ROOT / "f4faff7c-generated-blitz.ohreplay.zip"
        result["push"] = call("push", str(bundle), "/sdcard/Download/f4faff7c-generated-blitz.ohreplay.zip", timeout=120).strip()
    elif command.get("action") == "inspect-replay-cache":
        room = command.get("room", "")
        if not re.fullmatch(r"[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}", room):
            raise ValueError("invalid replay UUID")
        base = "/sdcard/Android/data/" + qa.PACKAGE + "/cache/"
        result["package_metadata"] = [line.strip() for line in call("shell", "dumpsys", "package", qa.PACKAGE).splitlines() if "versionName=" in line or "versionCode=" in line]
        manifest = base + "replayManifest-" + room + ".txt"
        try:
            raw = subprocess.check_output(["adb", "-s", qa.SERIAL, "exec-out", "cat", manifest], timeout=20)
            stem = raw.decode("ascii", errors="replace").strip()
            if not re.fullmatch(r"[A-Za-z0-9_.-]{1,160}", stem):
                result["manifest_unrecognized"] = {"bytes": len(raw), "hex_prefix": raw[:100].hex()}
                stem = ""
            result["manifest"] = {"name": Path(manifest).name, "bytes": len(raw), "ends_lf": raw.endswith(b"\n"), "stem": stem}
            listing = call("shell", "ls", "-l", base, timeout=30).splitlines()
            result["matching_entries"] = [line for line in listing if (stem and stem in line) or "replayManifest-" + room in line]
        except subprocess.SubprocessError:
            result["manifest"] = None
    elif command.get("action") == "find-replay":
        room = command.get("room", "")
        if not re.fullmatch(r"[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}", room):
            raise ValueError("invalid replay UUID")
        sources = []
        for kind, args, prefix in (
            ("private", ("shell", "run-as", qa.PACKAGE, "find", "files", "-type", "f"), "files/"),
            ("external", ("shell", "find", "/sdcard/Android/data/"+qa.PACKAGE+"/files", "-type", "f"), "/sdcard/Android/data/"+qa.PACKAGE+"/files/"),
        ):
            try:
                listing = call(*args, timeout=60).splitlines()
            except subprocess.SubprocessError:
                continue
            for path in listing:
                if path.startswith(prefix) and room in path.lower() and re.fullmatch(r"[A-Za-z0-9_./-]+", path) and (".vgr" in path.lower() or path.lower().endswith(".json")):
                    sources.append((kind, path))
        result["room"] = room
        result["matched_files"] = len(sources)
        if sources:
            destination = OUT / ("native-replay-"+room)
            destination.mkdir(exist_ok=False)
            for index, (kind, path) in enumerate(sources):
                args = (["exec-out", "run-as", qa.PACKAGE, "cat", path] if kind == "private" else ["exec-out", "cat", path])
                data = subprocess.check_output(["adb", "-s", qa.SERIAL, *args], timeout=60)
                (destination / (str(index).zfill(4)+"-"+Path(path).name)).write_bytes(data)
            result["destination"] = destination.name
    elif command.get("action") == "observe-match":
        directory = OUT / ("frames-" + label)
        directory.mkdir(exist_ok=False)
        def set_phase(phase, step=None):
            state = {"phase": phase, "time": datetime.now().astimezone().isoformat(timespec="milliseconds")}
            if step is not None:
                state["step"] = step
            atomic_write(directory / "capture-phase.json", json.dumps(state))
        def failure_context(error):
            try: observed = call("shell", "pidof", qa.PACKAGE).strip() or None
            except subprocess.SubprocessError: observed = None
            try: info = exits(call("shell", "dumpsys", "activity", "exit-info", qa.PACKAGE))
            except subprocess.SubprocessError: info = []
            expected = command.get("pid")
            record = {"time": datetime.now().astimezone().isoformat(timespec="milliseconds"), "error": str(error), "expected_pid": expected, "observed_pid": observed, "exit_info": [x for x in info if x["pid"] == expected]}
            (directory / "failure-context.json").write_text(json.dumps(record, indent=2), encoding="utf-8")
        set_phase("carrier")
        finished = threading.Event()
        active_observer = finished
        def observe_context():
            while not finished.is_set():
                state = {"time": datetime.now().astimezone().isoformat(timespec="milliseconds")}
                try: state["game_pid"] = call("shell", "pidof", qa.PACKAGE).strip()
                except subprocess.SubprocessError: state["game_pid"] = None
                try:
                    activity = call("shell", "dumpsys", "activity", "activities")
                    state["game_activity_visible"] = any(qa.PACKAGE in s and ("visible=true" in s or "topResumed" in s) for s in activity.splitlines())
                except subprocess.SubprocessError: state["game_activity_visible"] = None
                try:
                    sockets = call("shell", "ss", "-nt")
                    state["lan_game_port_established"] = any("ESTAB" in s and re.search(r"192\.168\.31\.68:71\d\d\b", s) for s in sockets.splitlines())
                except subprocess.SubprocessError: state["lan_game_port_established"] = None
                with (directory / "context.jsonl").open("a", encoding="utf-8") as log: log.write(json.dumps(state)+"\n")
                finished.wait(10)
        def observe():
            refs = qa.templates()
            def automatic_mount():
                import xml.etree.ElementTree as ET
                expected = (OUT / "auto-mount-room.txt").read_text(encoding="ascii").strip().lower()
                if not re.fullmatch(r"[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}", expected):
                    raise ValueError("missing exact room")
                def ensure_process():
                    if command.get("pid") and call("shell", "pidof", qa.PACKAGE).strip() != command["pid"]:
                        raise ValueError("game process changed")
                    if (directory / "stop").exists(): raise ValueError("runner stopped")
                def snap(name):
                    raw = subprocess.check_output(["adb", "-s", qa.SERIAL, "exec-out", "screencap", "-p"], timeout=15)
                    (directory / (name + ".png")).write_bytes(raw)
                    with Image.open(io.BytesIO(raw)) as im:
                        return qa.normalized(im.convert("RGB"))
                def game_tap(reference_x, y):
                    raw = subprocess.check_output(["adb", "-s", qa.SERIAL, "exec-out", "screencap", "-p"], timeout=15)
                    with Image.open(io.BytesIO(raw)) as im:
                        origin = content_x_origin(im.convert("RGB"))
                    call("shell", "input", "tap", str(reference_x - 90 + origin), str(y))
                def read_hierarchy():
                    tmp = "/sdcard/Download/000-OpenHalcyon/window.xml"
                    call("shell", "uiautomator", "dump", tmp, timeout=30)
                    data = call("shell", "cat", tmp, timeout=15)
                    call("shell", "rm", tmp, timeout=15)
                    return ET.fromstring(data)
                def hierarchy():
                    return guarded_ui_snapshot(ensure_process, read_hierarchy)
                def choose(root, predicate):
                    found = [n for n in root.iter("node") if predicate(n.attrib.get("text", ""))]
                    if len(found) != 1:
                        raise ValueError("expected one matching dialog element")
                    bounds = re.fullmatch(r"\[(\d+),(\d+)\]\[(\d+),(\d+)\]", found[0].attrib.get("bounds", ""))
                    if not bounds: raise ValueError("missing bounds")
                    a,b,c,d = map(int, bounds.groups())
                    ensure_process()
                    call("shell", "input", "tap", str((a+c)//2), str((b+d)//2))
                ensure_process()
                set_phase("mount", "chooser")
                if command.get("api_mount") is True:
                    from native_replay_http import ReplayHttp

                    token_file = os.environ.get("OH_NATIVE_REPLAY_API_TOKEN_FILE")
                    if not token_file:
                        raise ValueError("this collector has no native replay API credential path")
                    archive_sha = command.get("archive_sha256", "")
                    api = ReplayHttp(token_file)
                    mount = guarded_ui_snapshot(
                        ensure_process, lambda: api.mount_current_recording(expected, archive_sha, command["pid"]),
                    )
                    atomic_write(directory / "mount.api.json", json.dumps(mount, indent=2))
                else:
                    game_tap(2090, 100)
                    time.sleep(.5)
                    snap("mount-chooser")
                    tree = hierarchy()
                    if not any(n.attrib.get("text") == "Choose this match's recording" for n in tree.iter("node")):
                        raise ValueError("recording chooser absent")
                    choose(tree, lambda s: expected[:8] in s.lower())
                    set_phase("mount", "confirm")
                    time.sleep(.4)
                    snap("mount-confirm")
                    tree = hierarchy()
                    texts = [n.attrib.get("text", "") for n in tree.iter("node")]
                    if "Mount staged replay?" not in texts or not any(expected[:8] in s.lower() for s in texts):
                        raise ValueError("mount confirmation mismatch")
                    choose(tree, lambda s: s.strip().casefold() == "mount")
                    set_phase("mount", "result")
                    time.sleep(1)
                    snap("mount-result")
                    tree = hierarchy()
                    texts = [n.attrib.get("text", "") for n in tree.iter("node")]
                    count = int(command.get("chunks", 20))
                    if "Replay mounted" not in texts or not any(re.search(r"\b" + str(count) + r" chunks?\b", s) for s in texts):
                        raise ValueError("mount success not confirmed")
                    choose(tree, lambda s: s.strip().casefold() == "ok")
                time.sleep(.4)
                if qa.scene(snap("before-replay"), refs) != "settled":
                    raise ValueError("settlement no longer visible")
                ensure_process()
                if command.get("api_mount") is True:
                    playback = guarded_ui_snapshot(ensure_process, api.play)
                    if playback.get("playback_requested") is not True:
                        raise ValueError("native replay API did not request playback")
                    atomic_write(directory / "playback-start.api.json", json.dumps(playback, indent=2))
                else:
                    game_tap(200, 850)
                set_phase("playback")
                print("AUTO_REPLAY_STARTED", expected, datetime.now().isoformat(timespec="seconds"), flush=True)
                seen_hud = False
                replay_deadline = time.monotonic() + 600
                replay_index = 0
                while time.monotonic() < replay_deadline:
                    started = time.monotonic()
                    ensure_process()
                    replay_frame = snap("playback-%04d" % replay_index)
                    replay_scene = qa.scene(replay_frame, refs)
                    with (directory / "playback.jsonl").open("a", encoding="utf-8") as log:
                        log.write(json.dumps({"index": replay_index, "time": datetime.now().astimezone().isoformat(timespec="milliseconds"), "scene": replay_scene}) + "\n")
                    if replay_index > 3 and replay_scene == "hud": seen_hud = True
                    if seen_hud and replay_scene == "settled":
                        print("AUTO_REPLAY_FINISHED", expected, replay_index, flush=True)
                        (directory / "complete.json").write_text(json.dumps({"room": expected, "index": replay_index}), encoding="utf-8")
                        break
                    replay_index += 1
                    time.sleep(max(0, 2.5 - (time.monotonic() - started)))
                else:
                    raise ValueError("playback observation timed out")
            deadline = time.monotonic() + 480
            index = 0
            while time.monotonic() < deadline:
                started = time.monotonic()
                try:
                    if (directory / "stop").exists():
                        raise ValueError("runner stopped")
                    if command.get("pid") and call("shell", "pidof", qa.PACKAGE).strip() != command["pid"]:
                        raise ValueError("game process changed")
                    data = subprocess.check_output(["adb", "-s", qa.SERIAL, "exec-out", "screencap", "-p"], timeout=15)
                    with Image.open(io.BytesIO(data)) as source:
                        frame = source.convert("RGB")
                    if frame.size == qa.SCREEN_SIZE: frame = qa.normalized(frame)
                    scene = qa.scene(frame, refs)
                    tick = datetime.now().astimezone().isoformat(timespec="milliseconds")
                    frame.save(directory / f"{index:04d}.jpg", quality=80)
                    with (directory / "frames.jsonl").open("a", encoding="utf-8") as log:
                        log.write(json.dumps({"index": index, "time": tick, "scene": scene})+"\n")
                    if scene == "settled":
                        (directory / "settlement.png").write_bytes(data)
                        print("OBSERVED_SETTLEMENT",label,tick,flush=True)
                        if command.get("auto_mount") is True:
                            try: automatic_mount()
                            except (OSError, ValueError, subprocess.SubprocessError) as error:
                                print("AUTO_MOUNT_STOP", type(error).__name__, str(error), flush=True)
                                failure_context(error)
                                (directory / "failure.json").write_text(json.dumps({"error": str(error)}), encoding="utf-8")
                        finished.set()
                        return
                except (OSError, subprocess.SubprocessError) as error:
                    print("OBSERVE_RETRY",type(error).__name__,flush=True)
                except ValueError as error:
                    failure_context(error)
                    (directory / "failure.json").write_text(json.dumps({"error": str(error)}), encoding="utf-8")
                    finished.set()
                    return
                index += 1
                time.sleep(max(0, 2.0 - (time.monotonic() - started)))
            print("OBSERVE_LIMIT",label,flush=True)
            (directory / "failure.json").write_text(json.dumps({"error": "carrier observation timed out"}), encoding="utf-8")
            finished.set()
        threading.Thread(target=observe_context, daemon=True).start()
        threading.Thread(target=observe, daemon=True).start()
        result["frames"] = directory.name
    elif command.get("action") == "diagnostic-window":
        pid = str(command.get("pid", ""))
        start, end = command.get("start", ""), command.get("end", "")
        if not pid.isdigit() or not re.fullmatch(r"\d\d-\d\d \d\d:\d\d:\d\d", start) or not re.fullmatch(r"\d\d-\d\d \d\d:\d\d:\d\d", end):
            raise ValueError("invalid diagnostic window")
        collected = []
        counts = {}
        subject = re.compile(r"(?<!\d)"+re.escape(pid)+r"(?!\d)")
        relevant = re.compile(r"(?i)process|\bpid\b|activity|\bstart\b|\bdied\b|\bkill\b|fatal|crash|abort|signal|socket|timeout|connect|network|disconnect|exception|focus|anr|am_proc")
        for buffer in ("main", "system", "events", "crash"):
            try:
                lines = call("logcat", "-b", buffer, "-d", "-v", "threadtime", timeout=45).splitlines()
            except subprocess.SubprocessError:
                counts[buffer] = "unavailable"
                continue
            rows = [line for line in lines if start <= line[:14] <= end[:14]
                    and (qa.PACKAGE in line or subject.search(line)) and relevant.search(line)]
            counts[buffer] = {"lines": len(rows), "first_available": lines[0][:18] if lines else None,
                              "last_available": lines[-1][:18] if lines else None}
            for line in rows:
                # Keep target diagnostics without host addresses or endpoint tokens.
                line = re.sub(r"\b(?:\d{1,3}\.){3}\d{1,3}(?::\d+)?\b", "<address>", line)
                collected.append(f"[{buffer}] {line}")
        merge_lines(OUT / ("diagnostic-" + label + ".log"), collected)
        try: result["game_pid_now"] = call("shell", "pidof", qa.PACKAGE).strip()
        except subprocess.SubprocessError: result["game_pid_now"] = None
        result["buffers"] = counts
    else:
        raise ValueError("unsupported UI request")
    (OUT / ("ui-" + label + ".json")).write_text(json.dumps(result), encoding="utf-8")
    request.unlink()
    print("UI_DONE", json.dumps(result), flush=True)


def selftest():
    lines = [
        "11-24 12:00:00.001  123  124 F DEBUG : pid: 25152, tid: 25153, name: GL",
        "11-24 12:00:00.002  123  124 F DEBUG : Cmdline: com.superevilmegacorp.game",
        "11-24 12:00:00.003  123  124 F DEBUG : Abort message: example",
        "11-24 12:00:00.004  123  124 F DEBUG : #00 pc 123 libGameKindred.so",
        "11-24 12:00:00.005  777  778 F DEBUG : unrelated app",
    ]
    got = native_lines(lines, "25152", "2026-11-24 12:00:00.005")
    assert len(got) == 4 and "Abort message" in got[2] and "#00 pc" in got[3]
    print("synthetic parser: PASS", flush=True)


def main():
    selftest()
    OUT.mkdir(exist_ok=True)
    stop = threading.Event()
    ring = collections.deque(maxlen=30000)
    spool = NativeSpool(OUT / "native-pending")
    native = NativeCrashes(spool.persist)
    lock = threading.Lock()
    with qa.exclusive_device():
        baseline = exits(call("shell", "dumpsys", "activity", "exit-info", qa.PACKAGE))
        watermark = OUT / "watermark.json"
        if watermark.exists():
            known = {tuple(item) for item in json.loads(watermark.read_text(encoding="utf-8"))}
        else:
            # Original collector began at this device-local time; keep later exits
            # visible across the one-time collector upgrade.
            known = {(r["pid"], r["time"]) for r in baseline if r["time"] < "2026-11-24 13:35:19"}
            atomic_write(watermark, json.dumps(sorted(known)))
        print("LOCKED", "device_time", call("shell", "date", "+%Y-%m-%dT%H:%M:%S%z").strip(), flush=True)
        try:
            print("GAME_PID", call("shell", "pidof", qa.PACKAGE).strip(), flush=True)
        except subprocess.SubprocessError:
            print("GAME_PID none", flush=True)
        print("BASELINE", json.dumps(baseline[:3]), flush=True)
        # Inspect current system buffers for the latest historical victim, but save only matched blocks.
        old = call("logcat", "-b", "all", "-d", "-v", "threadtime", timeout=45).splitlines()
        for row in baseline[:3]:
            selected = matched(old, row["pid"], row["time"])
            evidence = native_lines(old, row["pid"], row["time"]) + spool.attach(row)
            if evidence:
                folder = OUT / safe_name(row)
                folder.mkdir(exist_ok=True)
                merge_lines(folder / "matched-native.log", evidence)
            if selected:
                merge_lines(OUT / (safe_name(row) + "-existing.log"), selected)
            print("EXISTING", row["pid"], "matched_lines", len(selected), flush=True)
        del old

        def stream():
            while not stop.is_set():
                try:
                    proc = subprocess.Popen(
                        ["adb", "-s", qa.SERIAL, "logcat", "-b", "all", "-T", "3000", "-v", "threadtime"],
                        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True,
                        encoding="utf-8", errors="replace",
                    )
                    try:
                        print("STREAM_STARTED", datetime.now().isoformat(timespec="seconds"), flush=True)
                        for line in proc.stdout:
                            line = line.rstrip("\n")
                            try:
                                native.feed(line)
                            except OSError as error:
                                print("NATIVE_SAVE_RETRY", type(error).__name__, flush=True)
                            with lock:
                                ring.append(line)
                            if stop.is_set():
                                break
                    finally:
                        if proc.poll() is None:
                            proc.terminate()
                        proc.wait(timeout=10)
                except (OSError, subprocess.SubprocessError) as error:
                    print("STREAM_RETRY", type(error).__name__, flush=True)
                print("STREAM_DISCONNECTED", datetime.now().isoformat(timespec="seconds"), flush=True)
                stop.wait(3)

        threading.Thread(target=stream, daemon=True).start()
        threading.Thread(target=watch_app_exit_history, args=(stop,), daemon=True).start()
        print("READY", str(OUT), flush=True)
        reports_inflight = set()
        watermark_lock = threading.Lock()

        def mark_known(key):
            with watermark_lock:
                known.add(key)
                atomic_write(watermark, json.dumps(sorted(known)))

        def finish_report(row, folder, stage_file, stage):
            key = row["pid"], row["time"]
            try:
                stored = folder / "system-bugreport.zip"
                if stored.is_file():
                    inspect_report(stored, folder, row)
                elif (not stage.get("report_complete")
                      and abs((datetime.now() - datetime.fromisoformat(row["time"])).total_seconds()) <= 300):
                    with TemporaryDirectory(prefix="openhalcyon-android-report-") as temporary:
                        report = Path(temporary) / "bugreport.zip"
                        subprocess.run(["adb", "-s", qa.SERIAL, "bugreport", str(report)],
                                       timeout=600, check=True)
                        inspect_report(report, folder, row)
                    print("BUGREPORT_FILTERED", row["pid"], flush=True)
                elif not stage.get("report_complete"):
                    stage["report_status"] = "outside_fresh_capture_window"
                stage["report_complete"] = True
                atomic_write(stage_file, json.dumps(stage))
                mark_known(key)
            except (subprocess.SubprocessError, OSError, ValueError) as error:
                print("REPORT_RETRY", row["pid"], type(error).__name__, flush=True)
            finally:
                reports_inflight.discard(key)
        while True:
            time.sleep(10)
            try:
                process_ui_command()
                rows = exits(call("shell", "dumpsys", "activity", "exit-info", qa.PACKAGE))
                for row in reversed(rows):
                    key = row["pid"], row["time"]
                    if key in known: continue
                    if row["reason"] not in (2, 4, 5):
                        mark_known(key)
                        continue
                    folder = OUT / safe_name(row)
                    folder.mkdir(exist_ok=True)
                    if not (folder / "exit.json").exists():
                        print("NATURAL_EXIT", json.dumps(row), flush=True)
                        (folder / "exit.json").write_text(json.dumps(row, indent=2)+"\n", encoding="utf-8")
                # Pending exit.json files survive USB loss, process restart and ExitInfo rotation.
                for pending in sorted(OUT.glob("*/exit.json")):
                    row = json.loads(pending.read_text(encoding="utf-8"))
                    key = row["pid"], row["time"]
                    folder = pending.parent
                    merge_lines(folder / "matched-native.log", spool.attach(row))
                    if key in known: continue
                    stage_file = folder / "stage.json"
                    stage = json.loads(stage_file.read_text(encoding="utf-8")) if stage_file.exists() else {"scans": 0}
                    if not (folder / "device-clock.txt").exists():
                        (folder / "device-clock.txt").write_text(call("shell", "date", "+%Y-%m-%dT%H:%M:%S%z"), encoding="utf-8")
                    for delay in (3, 12, 20)[stage["scans"]:]:
                        priority = ui_priority_active(OUT, time.time())
                        if priority and stage["scans"] > 0:
                            break
                        if not priority:
                            time.sleep(delay)
                        fresh = call("logcat", "-b", "all", "-d", "-v", "threadtime", timeout=45).splitlines()
                        with lock: fresh = list(ring) + fresh
                        selected = matched(fresh, row["pid"], row["time"])
                        merge_lines(folder / "matched-system.log", selected)
                        merge_lines(folder / "matched-native.log", native_lines(fresh, row["pid"], row["time"]))
                        try:
                            if not priority:
                                app_reports(folder, row)
                        except (subprocess.SubprocessError, OSError, ValueError) as error:
                            print("APP_REPORT_UNAVAILABLE", row["pid"], type(error).__name__, flush=True)
                        stage["scans"] += 1
                        atomic_write(stage_file, json.dumps(stage))
                        print("MATCHED", row["pid"], len(selected), "lines", "scan",stage["scans"],flush=True)
                    if ui_priority_active(OUT, time.time()):
                        continue
                    if not reports_inflight:
                        reports_inflight.add(key)
                        threading.Thread(target=finish_report, args=(row, folder, stage_file, stage), daemon=True).start()
                print("HEALTH", datetime.now().isoformat(timespec="seconds"), "buffered",len(ring),flush=True)
            except (subprocess.SubprocessError, OSError, ValueError, json.JSONDecodeError) as error:
                print("DEVICE_RETRY", type(error).__name__, flush=True)


if __name__ == "__main__":
    main()
