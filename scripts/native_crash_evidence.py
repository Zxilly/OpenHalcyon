"""Select bounded, process-attributed Android native crash evidence."""
from collections import deque
from datetime import datetime, timedelta, timezone
from pathlib import Path
import base64
import binascii
import hashlib
import json
import os
import re
import struct
from tempfile import NamedTemporaryFile

PACKAGE = "com.superevilmegacorp.game"
THREADTIME = re.compile(r"^(\d\d-\d\d \d\d:\d\d:\d\d\.\d+)\s+(\d+)\s+(\d+)\s+[A-Z]\s+([^:]+):\s*(.*)$")
HEADER = re.compile(r"^pid:\s*(\d+),\s*tid:\s*\d+\b")
CMDLINE = re.compile(r"^Cmdline:\s*(\S+)\s*$")
FATAL = re.compile(r"^Fatal signal \d+ .*?\(.*?\).*?\bpid\s+(\d+)\s+\(")
SIGNAL = re.compile(r"^signal\s+\d+\s+\(")
FRAME = re.compile(r"^#\d+\s+pc\s+[0-9a-f]+\b", re.I)
ART_TAGS = {"art", "AndroidRuntime", "ilmegacorp.game"}
TAGS = {"DEBUG", "debuggerd", "crash_dump32", "crash_dump64", "tombstoned"}
PROCESS = re.compile(r"(?<![\w.])" + re.escape(PACKAGE) + r"(?:\:[\w.-]+)?(?![\w.])")
WINDOW = timedelta(seconds=15)
MAX_LINES = 128
MAX_WRITERS = 64


def game_process(name):
    return name == PACKAGE or name.startswith(PACKAGE + ":")


def time_at(stamp, around):
    candidates = []
    for year in (around.year - 1, around.year, around.year + 1):
        try:
            candidates.append(datetime.strptime(f"{year}-{stamp}", "%Y-%m-%d %H:%M:%S.%f"))
        except ValueError:
            continue
    return min(candidates, key=lambda value: abs(value - around)) if candidates else None


def atomic_write(path, text):
    with NamedTemporaryFile(mode="w", encoding="utf-8", dir=path.parent,
                            prefix=path.name + ".", suffix=".tmp", delete=False) as handle:
        temp = Path(handle.name)
        try:
            handle.write(text)
            handle.flush()
            os.fsync(handle.fileno())
        except BaseException:
            handle.close()
            temp.unlink(missing_ok=True)
            raise
    try:
        temp.replace(path)
    finally:
        temp.unlink(missing_ok=True)


class NativeCrashes:
    """Track writers in memory, emitting only strongly attributed victim records."""

    def __init__(self, sink, clock=datetime.now):
        self.sink = sink
        self.clock = clock
        self.blocks = {}
        self.anchors = {}
        self.art_threads = {}

    def anchor(self, when, pid):
        if len(self.anchors) >= MAX_WRITERS:
            del self.anchors[min(self.anchors, key=self.anchors.get)]
        self.anchors[str(pid)] = when

    def feed(self, line):
        if len(line) > 4096:
            return
        match = THREADTIME.match(line)
        if match is None:
            return
        stamp, writer, tid, tag, body = match.groups()
        tag = tag.strip()
        if tag != "libc" and tag not in TAGS and tag not in ART_TAGS:
            return
        when = time_at(stamp, self.clock())
        if when is None:
            return
        fatal = FATAL.match(body) if tag == "libc" else None
        if fatal and fatal[1] == writer and PROCESS.search(body):
            self.anchor(when, writer)
            self.sink(writer, when, [line])
        if tag in ART_TAGS:
            key = writer, tid
            if "JNI DETECTED ERROR IN APPLICATION" in body and PROCESS.search(body):
                self.anchor(when, writer)
                if len(self.art_threads) >= MAX_WRITERS:
                    del self.art_threads[min(self.art_threads, key=self.art_threads.get)]
                self.art_threads[key] = when
                self.sink(writer, when, [line])
            elif (start := self.art_threads.get(key)) is not None and abs(when - start) <= WINDOW:
                if re.search(r"Runtime aborting|\bnative:\s+#\d+\s+pc\s+[0-9a-f]+|\bat com\.superevilmegacorp\.", body):
                    self.sink(writer, start, [line])
            return
        if tag not in TAGS:
            return
        key = writer, tid, tag
        header = HEADER.match(body)
        cmdline = CMDLINE.match(body)
        inline = re.search(r">>>\s*(\S+)\s*<<<", body) if header else None
        block = self.blocks.get(key)
        if (block is None or abs(when - block["last"]) > WINDOW or body.startswith("*** *** ***")
                or (header and block["pid"] is not None) or (cmdline and block["package"] is not None)):
            if len(self.blocks) >= MAX_WRITERS:
                del self.blocks[min(self.blocks, key=lambda key: self.blocks[key]["last"])]
            block = {"first": when, "last": when, "pid": None, "package": None, "lines": deque(maxlen=MAX_LINES)}
            self.blocks[key] = block
        block["last"] = when
        if cmdline:
            block["package"] = cmdline[1]
        if header:
            block["pid"] = header[1]
            if inline:
                block["package"] = inline[1]
        if header or cmdline or SIGNAL.match(body) or FRAME.match(body) or body.startswith((
                "*** *** ***", "Abort message:", "backtrace:", "Cause:")):
            block["lines"].append(line)
        else:
            return
        pid = block["pid"]
        if not pid:
            return
        package = block["package"]
        anchor = self.anchors.get(pid)
        if (package is not None and game_process(package)) or (
                package is None and anchor is not None and abs(when - anchor) <= WINDOW):
            key_time = anchor if anchor is not None and abs(when - anchor) <= WINDOW else block["first"]
            self.sink(pid, key_time, list(block["lines"]))
        for stale in [value for value, event in self.anchors.items() if abs(when - event) > WINDOW]:
            del self.anchors[stale]


def native_lines(lines, pid, event_text):
    event = datetime.fromisoformat(event_text)
    selected = {}
    parser = NativeCrashes(lambda found, when, rows: selected.update(dict.fromkeys(rows))
                          if found == str(pid) and abs(when - event) <= WINDOW else None,
                          clock=lambda: event)
    parser.anchor(event, pid)
    for line in lines:
        parser.feed(line)
    return list(selected)


def report_lines(lines, pid, event_text):
    event = datetime.fromisoformat(event_text)
    selected = dict.fromkeys(native_lines(lines, pid, event_text))
    groups = []
    current = []
    for line in lines:
        body = line.strip()
        if body.startswith("*** *** ***") and current:
            groups.append(current)
            current = []
        if not THREADTIME.match(line):
            current.append(body)
            if len(current) > 4096:
                current = []
    if current:
        groups.append(current)
    for group in groups:
        owners = [entry[1] for line in group if (entry := CMDLINE.match(line))]
        victims = [entry[1] for line in group if (entry := HEADER.match(line))]
        stamps = [line.removeprefix("Timestamp:").strip() for line in group if line.startswith("Timestamp:")]
        if len(owners) != 1 or not game_process(owners[0]) or victims != [str(pid)] or len(stamps) != 1:
            continue
        try:
            timestamp = datetime.fromisoformat(stamps[0]).replace(tzinfo=None)
        except ValueError:
            continue
        if abs(timestamp - event) > WINDOW:
            continue
        fields = [line for line in group if len(line) <= 4096 and (
            HEADER.match(line) or CMDLINE.match(line) or SIGNAL.match(line) or FRAME.match(line)
            or line.startswith(("Timestamp:", "Abort message:", "backtrace:", "Cause:")))]
        selected.update(dict.fromkeys(fields[:MAX_LINES]))
    return list(selected)[:MAX_LINES]


class NativeSpool:
    def __init__(self, root):
        self.root = Path(root)
        self.root.mkdir(parents=True, exist_ok=True)

    def persist(self, pid, when, lines):
        name = when.strftime("%Y-%m-%d_%H-%M-%S.%f") + "-pid" + pid
        path = self.root / (name + ".log")
        old = path.read_text(encoding="utf-8").splitlines() if path.exists() else []
        combined = list(dict.fromkeys(old + lines))[:MAX_LINES]
        if combined != old:
            atomic_write(path, "\n".join(combined) + "\n")

    def attach(self, row):
        event = datetime.fromisoformat(row["time"])
        selected = {}
        for path in sorted(self.root.glob("*-pid" + row["pid"] + ".log")):
            try:
                stamp = path.stem.rsplit("-pid", 1)[0]
                when = datetime.strptime(stamp, "%Y-%m-%d_%H-%M-%S.%f")
                if abs(when - event) <= WINDOW:
                    selected.update(dict.fromkeys(path.read_text(encoding="utf-8").splitlines()))
            except (ValueError, FileNotFoundError):
                continue
        return list(selected)[:MAX_LINES]


MAX_SDK_BYTES = 8 * 1024 * 1024


def sdk_metadata(blob, row, device_clock):
    """Read only standard Minidump directory, process, exception and module metadata."""
    if len(blob) > MAX_SDK_BYTES:
        return {"status": "size_limit"}
    if not blob.startswith(b"MDMP"):
        try:
            wrapper = json.loads(blob)
        except (ValueError, UnicodeError):
            return {"status": "unsupported_format"}
        if not isinstance(wrapper, dict) or not isinstance(wrapper.get("base64EncodedCrash"), str):
            return {"status": "not_native_report"}
        try:
            blob = base64.b64decode(wrapper["base64EncodedCrash"], validate=True)
        except (ValueError, binascii.Error):
            return {"status": "invalid_wrapper"}
    if not blob.startswith(b"MDMP"):
        return {"status": "unsupported_minidump"}

    def fields(form, offset):
        return struct.unpack_from("<" + form, blob, offset)

    try:
        version, count, directory, _, timestamp = fields("5I", 4)
        if version & 0xFFFF != 0xA793 or count > 128:
            return {"status": "unsupported_minidump"}
        streams = {}
        for index in range(count):
            kind, size, offset = fields("3I", directory + index * 12)
            if kind in {4, 6, 7, 15}:
                if kind in streams or offset + size > len(blob):
                    return {"status": "truncated_metadata"}
                streams[kind] = size, offset
        if not {4, 6, 15} <= streams.keys():
            return {"status": "missing_identity_or_exception_metadata"}
        misc_size, misc = streams[15]
        if misc_size < 12:
            return {"status": "missing_process_identity"}
        declared, flags, pid = fields("3I", misc)
        if not (12 <= declared <= misc_size and flags & 1) or not timestamp:
            return {"status": "missing_process_identity"}
        if str(pid) != row["pid"]:
            return {"status": "different_process"}
        offset = datetime.fromisoformat(device_clock.strip()).tzinfo
        if offset is None:
            return {"status": "unknown_clock_offset"}
        expected = datetime.fromisoformat(row["time"]).replace(tzinfo=offset)
        created = datetime.fromtimestamp(timestamp, tz=timezone.utc)
        if abs(expected - created) > WINDOW:
            return {"status": "outside_exit_window"}
        exception_size, exception_offset = streams[6]
        if exception_size < 32:
            return {"status": "truncated_exception"}
        thread, _, code = fields("3I", exception_offset)
        address, = fields("Q", exception_offset + 24)
        module_size, module_offset = streams[4]
        if module_size < 4:
            return {"status": "truncated_module_list"}
        modules, = fields("I", module_offset)
        if modules > 4096 or 4 + modules * 108 > module_size:
            return {"status": "truncated_module_list"}
        result = {"status": "attributed", "pid": pid, "thread": thread,
                  "timestamp": created.isoformat(), "exception_code": code}
        if 7 in streams and streams[7][0] >= 2:
            architecture, = fields("H", streams[7][1])
            result["abi"] = {0: "x86", 5: "arm", 9: "x86_64", 12: "arm64"}.get(architecture, "unknown")
        for index in range(modules):
            base, size, _, _, name = fields("Q4I", module_offset + 4 + index * 108)
            if base <= address < base + size:
                length, = fields("I", name)
                if 0 < length <= 2048 and length % 2 == 0 and name + 4 + length <= len(blob):
                    basename = blob[name + 4:name + 4 + length].decode("utf-16-le").rsplit("/", 1)[-1]
                    if re.fullmatch(r"[A-Za-z0-9_.+-]{1,150}", basename):
                        result.update(module=basename, module_offset=hex(address - base))
                break
        return result
    except (OSError, OverflowError, ValueError, struct.error, UnicodeError):
        return {"status": "invalid_or_incomplete_metadata"}


MAX_API_SUMMARY = 128 * 1024
MAX_API_TRACE = 4 * 1024 * 1024
API_TRACE_ROOT = "files/oh-exit-history/"


def select_api_exit(blob, event, device_clock):
    if not blob:
        return {"status": "summary_unavailable"}
    if len(blob) > MAX_API_SUMMARY:
        return {"status": "summary_size_limit"}
    try:
        summary = json.loads(blob)
        offset = datetime.fromisoformat(device_clock.strip()).tzinfo
        if offset is None:
            return {"status": "unknown_clock_offset"}
        time_ms = int(datetime.fromisoformat(event["time"]).replace(tzinfo=offset).timestamp() * 1000)
        if (summary["version"] != 1 or summary["package"] != PACKAGE
                or summary["query_status"] != "ok" or int(summary["api"]) < 30
                or not isinstance(summary["records"], list) or len(summary["records"]) > 32):
            return {"status": "invalid_api_summary"}
        matches = [record for record in summary["records"] if isinstance(record, dict)
                   and record.get("process") == PACKAGE and record.get("pid") == int(event["pid"])
                   and abs(int(record["timestamp_ms"]) - time_ms) <= 1000
                   and record.get("reason") == event["reason"] and record.get("status") == event["status"]]
        if len(matches) != 1:
            return {"status": "no_unique_matching_api_exit"}
        record, = matches
        stamp = int(record["timestamp_ms"])
        captured = int(summary["captured_at_ms"])
        if captured < stamp:
            return {"status": "invalid_api_summary"}
        evidence = {"status": "attributed", "source": "ApplicationExitInfo", "package": PACKAGE,
                    "pid": record["pid"], "timestamp_ms": stamp, "reason": record["reason"],
                    "signal_status": record["status"], "api": int(summary["api"]),
                    "captured_at_ms": captured}
        trace_status = record.get("trace_status")
        known = {"saved", "not_native_candidate", "native_trace_api_unavailable", "not_retained_by_android",
                 "size_limit", "identity_mismatch", "unrecognized_trace", "trace_io_error"}
        evidence["trace_status"] = trace_status if trace_status in known else "unknown"
        if evidence["trace_status"] == "saved":
            name = f"exit-{record['pid']}-{stamp}.pb"
            digest = record.get("trace_sha256")
            size = record.get("trace_bytes")
            if (record.get("trace_file") != name or not isinstance(digest, str)
                    or not re.fullmatch(r"[0-9a-f]{64}", digest)
                    or type(size) is not int or not 0 < size <= MAX_API_TRACE
                    or record.get("trace_format") != "android_debuggerd_tombstone_protobuf"):
                evidence["trace_status"] = "invalid_trace_metadata"
            else:
                evidence.update(trace_file=name, trace_sha256=digest, trace_bytes=size)
        return evidence
    except (AttributeError, KeyError, TypeError, ValueError, OverflowError):
        return {"status": "invalid_api_summary"}


def verify_api_trace(blob, evidence):
    return bool(blob and len(blob) == evidence["trace_bytes"]
                and hashlib.sha256(blob).hexdigest() == evidence["trace_sha256"])


RUNNER_PRIORITY_FILENAME = "native-replay-priority.json"
MANUAL_PRIORITY_FILENAME = "ui-priority"
RUNNER_PRIORITY_SECONDS = 1800
MANUAL_PRIORITY_SECONDS = 120


def ui_priority_active(root, now):
    root = Path(root)
    runner = root / RUNNER_PRIORITY_FILENAME
    try:
        marker = json.loads(runner.read_text(encoding="utf-8"))
        if (re.fullmatch(r"[0-9a-f]{32}", marker["token"])
                and 0 < float(marker["until"]) - now <= RUNNER_PRIORITY_SECONDS):
            return True
    except (OSError, KeyError, TypeError, ValueError):
        pass
    try:
        elapsed = now - (root / MANUAL_PRIORITY_FILENAME).stat().st_mtime
        return 0 <= elapsed <= MANUAL_PRIORITY_SECONDS
    except OSError:
        return False


def release_runner_priority(root, token):
    path = Path(root) / RUNNER_PRIORITY_FILENAME
    try:
        marker = json.loads(path.read_text(encoding="utf-8"))
        if marker.get("token") == token:
            path.unlink()
    except (OSError, AttributeError, ValueError):
        pass


# Android 13 AOSP debuggerd/proto/tombstone.proto. Skip all unneeded fields,
# including memory, register values, file descriptors, and log buffers.
def protobuf_fields(data):
    data = memoryview(data)
    offset = 0

    def varint():
        nonlocal offset
        value = 0
        for shift in range(0, 64, 7):
            if offset == len(data):
                break
            byte = data[offset]
            offset += 1
            if shift == 63 and byte > 1:
                break
            value |= (byte & 127) << shift
            if byte < 128:
                return value
        raise ValueError("invalid protobuf varint")

    while offset < len(data):
        tag = varint()
        field, kind = tag >> 3, tag & 7
        if not 0 < field < 2**29:
            raise ValueError("invalid protobuf field")
        if kind == 0:
            yield field, varint()
            continue
        if kind == 2:
            size = varint()
        elif kind in {1, 5}:
            size = 8 if kind == 1 else 4
        else:
            raise ValueError("unsupported protobuf wire type")
        if offset + size > len(data):
            raise ValueError("truncated protobuf field")
        if kind == 2:
            yield field, data[offset:offset + size]
        offset += size


def tombstone_projection(trace, evidence):
    if not verify_api_trace(trace, evidence):
        return {"status": "digest_mismatch"}
    try:
        def text(value, maximum=512):
            if not isinstance(value, memoryview):
                return ""
            return bytes(value[:maximum]).decode("utf-8", errors="replace").split("\x00", 1)[0]

        selected = {4: "", 5: 0, 6: 0, 9: None, 10: None, 14: None}
        threads = []
        for field, value in protobuf_fields(trace):
            if field == 16:
                threads.append(value)
            elif field in selected and (field != 9 or selected[field] is None):
                selected[field] = value
        timestamp = datetime.fromisoformat(re.sub(r" (?=[+-]\d{4}$)", "", text(selected[4])))
        delta = round(timestamp.timestamp() * 1000) - evidence["timestamp_ms"]
        if (timestamp.tzinfo is None or selected[5] != evidence["pid"] or not selected[6]
                or text(selected[9]) != PACKAGE or abs(delta) > 30000 or selected[10] is None):
            return {"status": "identity_mismatch"}
        signal = dict(protobuf_fields(selected[10]))
        number = signal.get(1, 0)
        if not number or (evidence["reason"] == 2 and number != evidence["signal_status"]):
            return {"status": "signal_mismatch"}
        tid = selected[6]
        records = [entry[2] for raw in threads if (entry := dict(protobuf_fields(raw))).get(1) == tid and 2 in entry]
        output = {"status": "attributed", "crashing_tid": tid, "relative_ms": delta,
                  "signal": number, "signal_name": text(signal.get(2), 40), "frames": []}
        if abort := text(selected[14]):
            output["abort_message"] = abort.replace("\r", " ").replace("\n", " ")
        if len(records) != 1:
            return output
        backtrace = output["frames"]
        for field, raw in protobuf_fields(records[0]):
            if field != 4 or len(backtrace) >= 8:
                continue
            frame = dict(protobuf_fields(raw))
            module = text(frame.get(6), 1024).rsplit("/", 1)[-1]
            build_id = text(frame.get(8), 128)
            entry = {}
            if re.fullmatch(r"[A-Za-z0-9_.+-]{1,150}", module):
                entry["module"] = module
            if re.fullmatch(r"[0-9a-fA-F]{8,128}", build_id):
                entry["build_id"] = build_id
            if function := text(frame.get(4), 256):
                entry["function"] = function.replace("\r", " ").replace("\n", " ")
            if type(frame.get(1)) is int:
                entry["relative_pc"] = hex(frame[1])
            if entry:
                backtrace.append(entry)
        return output
    except (TypeError, ValueError, OSError, OverflowError):
        return {"status": "unrecognized_trace"}
