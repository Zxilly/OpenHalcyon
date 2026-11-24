from datetime import datetime
import base64
import hashlib
import json
import os
import struct
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from native_crash_evidence import (
    NativeCrashes, NativeSpool, native_lines, report_lines, sdk_metadata, select_api_exit, verify_api_trace,
    release_runner_priority, tombstone_projection, ui_priority_active,
)

STAMP = "2026-11-24 23:56:47.244"
HEADER = "pid: 9182, tid: 9187, name: GLThread"
OWNER = "Cmdline: com.superevilmegacorp.game"


def line(body, writer=8111, millis="020", tag="DEBUG"):
    return f"11-24 23:56:47.{millis} {writer} {writer} F {tag}: {body}"


class NativeEvidenceTests(unittest.TestCase):
    def test_realistic_writer_interleaving_and_restart(self):
        rows = [line("*** *** ***"), line(OWNER), line(HEADER),
                line("Cmdline: com.other.app", 7888), line("pid: 19, tid: 21, name: other", 7888),
                line("signal 11 (SIGSEGV), code 1"), line("#00 pc fff1 libThirdParty.so", 7888),
                line("Abort message: gl failure"), line("backtrace:"), line("#00 pc 001234 libGameKindred.so")]
        with TemporaryDirectory() as directory:
            spool = NativeSpool(directory)
            parser = NativeCrashes(spool.persist, clock=lambda: datetime.fromisoformat(STAMP))
            for row in rows:
                parser.feed(row)
            reread = NativeSpool(directory).attach({"pid": "9182", "time": STAMP})
            self.assertEqual(reread, [row for row in rows if "8111" in row])
            self.assertEqual(len(list(Path(directory).glob("*.log"))), 1)

    def test_padded_explicit_victim_and_exit_time_anchor(self):
        rows = [line(HEADER, writer=8113), line("#01 pc 00aa libGameKindred.so", writer=8113),
                line("payload mentions PID 9182 and com.superevilmegacorp.game", writer=8117),
                line("#12 pc aabb libOther.so", writer=8117)]
        self.assertEqual(native_lines(rows, "9182", STAMP), rows[:2])
        self.assertFalse(native_lines(rows, "9182", "2026-11-25 23:56:47.244"))

    def test_plain_bugreport_matches_one_explicit_subject(self):
        rows = ["*** *** ***", "Timestamp: " + STAMP, OWNER, HEADER,
                "signal 11 (SIGSEGV)", "Abort message: surface", "#00 pc 1234 libGameKindred.so",
                "memory near registers: unrelated", "*** *** ***", "Timestamp: " + STAMP,
                "Cmdline: com.other.app", "pid: 9183, tid: 9187, name: other", "#00 pc aaaa libOther.so"]
        text = "\n".join(report_lines(rows, "9182", STAMP))
        self.assertIn("#00 pc 1234 libGameKindred.so", text)
        self.assertNotIn("unrelated", text)
        self.assertNotIn("libOther.so", text)

    def test_sdk_binary_and_wrapper_expose_only_bound_native_metadata(self):
        binary = bytearray(256)
        binary[:4] = b"MDMP"
        struct.pack_into("<5I", binary, 4, 0xA793, 4, 32, 0, int(datetime.fromisoformat("2026-11-24T23:56:47+08:00").timestamp()))
        for index, stream in enumerate(((15, 12, 80), (6, 32, 92), (7, 2, 124), (4, 112, 128))):
            struct.pack_into("<3I", binary, 32 + index * 12, *stream)
        struct.pack_into("<3I", binary, 80, 12, 1, 9182)
        struct.pack_into("<3I", binary, 92, 9187, 0, 11)
        struct.pack_into("<Q", binary, 116, 0x11234)
        struct.pack_into("<H", binary, 124, 12)
        module = "/app/libGameKindred.so".encode("utf-16-le")
        binary.extend(struct.pack("<I", len(module)) + module)
        struct.pack_into("<IQ4I", binary, 128, 1, 0x10000, 0x10000, 0, 0, 256)
        clock = "2026-11-24T23:56:47+0800"
        victim = {"pid": "9182", "time": STAMP}
        wrapper = json.dumps({"base64EncodedCrash": base64.b64encode(binary).decode(),
                              "crashDumpFileName": "example.dmp", "breadcrumbs": ["private"]}).encode()
        projected = sdk_metadata(binary, victim, clock)
        self.assertEqual(projected, sdk_metadata(wrapper, victim, clock))
        self.assertEqual(projected["status"], "attributed")
        self.assertEqual((projected["module"], projected["module_offset"], projected["abi"]),
                         ("libGameKindred.so", "0x1234", "arm64"))
        self.assertNotIn("breadcrumbs", projected)
        self.assertEqual(sdk_metadata(binary, {"pid": "9183", "time": STAMP}, clock)["status"],
                         "different_process")
        self.assertEqual(sdk_metadata(binary, {"pid": "9182", "time": "2026-11-25 01:00:00"}, clock)["status"],
                         "outside_exit_window")
        self.assertNotEqual(sdk_metadata(binary[:70], victim, clock)["status"], "attributed")

    def test_api_summary_private_metadata_has_exact_victim_and_digest(self):
        stamp = int(datetime.fromisoformat("2026-11-24T23:56:47.244+08:00").timestamp() * 1000)
        trace = b"opaque local Android evidence"
        digest = hashlib.sha256(trace).hexdigest()
        record = {"pid": 9182, "timestamp_ms": stamp, "process": "com.superevilmegacorp.game",
                  "reason": 2, "status": 11, "trace_status": "saved",
                  "trace_file": f"exit-9182-{stamp}.pb", "trace_bytes": len(trace),
                  "trace_sha256": digest, "trace_format": "android_debuggerd_tombstone_protobuf"}
        wrapper = {"version": 1, "package": record["process"], "api": 34, "query_status": "ok",
                   "captured_at_ms": stamp + 60000, "records": [record, {**record, "pid": 17}]}
        victim = {"pid": "9182", "time": STAMP, "reason": 2, "status": 11}
        def select():
            return select_api_exit(json.dumps(wrapper).encode(), victim, "2026-11-24T23:56:47+0800")
        evidence = select()
        self.assertEqual(evidence["status"], "attributed")
        self.assertTrue(verify_api_trace(trace, evidence))
        self.assertFalse(verify_api_trace(trace + b"wrong", evidence))
        self.assertNotIn("records", evidence)
        record["trace_file"] = "../external.pb"
        self.assertEqual(select()["trace_status"], "invalid_trace_metadata")
        record["process"] = "com.other.app"
        self.assertEqual(select()["status"], "no_unique_matching_api_exit")

    def test_aosp_tombstone_projects_crash_thread_without_logs_or_memory(self):
        def varint(value):
            result = bytearray()
            while value >= 128:
                result.append((value & 127) | 128)
                value >>= 7
            result.append(value)
            return bytes(result)

        def number(field, value):
            return varint(field * 8) + varint(value)

        def message(field, contents):
            if isinstance(contents, str):
                contents = contents.encode()
            return varint(field * 8 + 2) + varint(len(contents)) + contents

        def thread(tid, name):
            frame = (number(1, 0x1234) + message(4, name)
                     + message(6, "/app/libGameKindred.so") + message(8, "0011223344556677"))
            return message(16, number(1, tid) + message(2, number(1, tid) + message(4, frame)))
        timestamp = "2026-11-24 23:56:47.244 +0800"
        blob = (message(4, timestamp) + number(5, 9182) + number(6, 9187)
                + message(9, "com.superevilmegacorp.game") + message(10, number(1, 11) + message(2, "SIGSEGV"))
                + message(14, "owned abort") + thread(9187, "crashing_thread")
                + thread(1111, "unrelated_thread") + message(18, "other log data"))
        event = {"pid": 9182, "timestamp_ms": 1795535807244, "reason": 2, "signal_status": 11,
                 "trace_bytes": len(blob), "trace_sha256": hashlib.sha256(blob).hexdigest()}
        projected = tombstone_projection(blob, event)
        self.assertEqual(projected, {"status": "attributed", "crashing_tid": 9187, "relative_ms": 0,
                                     "signal": 11, "signal_name": "SIGSEGV", "abort_message": "owned abort",
                                     "frames": [{"module": "libGameKindred.so", "build_id": "0011223344556677",
                                                 "function": "crashing_thread", "relative_pc": "0x1234"}]})
        self.assertEqual(tombstone_projection(blob, {**event, "pid": 11478})["status"], "identity_mismatch")
        self.assertEqual(tombstone_projection(blob, {**event, "signal_status": 6})["status"], "signal_mismatch")
        self.assertEqual(tombstone_projection(blob + b"x", event)["status"], "digest_mismatch")

    def test_priority_expiry_is_bounded_and_clears_only_runner_owner(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            manual = root / "ui-priority"
            unrelated = root / "ui-priority.unrelated"
            runner = root / "native-replay-priority.json"
            now = 1000
            manual.touch()
            unrelated.write_text("untouched", encoding="utf8")
            os.utime(manual, (now - 121, now - 121))
            self.assertFalse(ui_priority_active(root, now))
            os.utime(manual, (now - 119, now - 119))
            self.assertTrue(ui_priority_active(root, now))
            self.assertFalse(ui_priority_active(root, now + 2))
            runner.write_text(json.dumps({"token": "a" * 32, "until": now + 180}), encoding="utf8")
            release_runner_priority(root, "b" * 32)
            self.assertTrue(runner.exists())
            self.assertTrue(ui_priority_active(root, now + 2))
            self.assertFalse(ui_priority_active(root, now + 181))
            release_runner_priority(root, "a" * 32)
            self.assertFalse(runner.exists())
            self.assertTrue(manual.exists())
            self.assertEqual(unrelated.read_text(encoding="utf8"), "untouched")

    @unittest.skipUnless(os.environ.get("HALCYON_QA_VISUAL_FIXTURE_DIR"), "requires captured device evidence")
    def test_actual_app_history_readback_matches_two_prior_signals(self):
        root = Path(os.environ["HALCYON_QA_VISUAL_FIXTURE_DIR"])
        report = root / "ui-exit-v2-read.json"
        if not report.exists():
            self.skipTest("requires archived ApplicationExitInfo readback")
        observed = json.loads(report.read_text(encoding="utf8"))
        self.assertTrue(observed["reporter-status.json"]["crittercism_ndk_installed"])
        blob = json.dumps(observed["summary.json"]).encode()
        for stamp, victim in (("2026-11-24 23:56:47.244", "9182"), ("2026-11-24 23:57:48.161", "11478")):
            folder = root / (stamp.replace(" ", "_").replace(":", "-") + "-pid" + victim)
            event = json.loads((folder / "exit.json").read_text(encoding="utf8"))
            clock = (folder / "device-clock.txt").read_text(encoding="utf8")
            evidence = select_api_exit(blob, event, clock)
            self.assertEqual((evidence["status"], evidence["pid"], evidence["signal_status"]),
                             ("attributed", int(victim), 11))
            self.assertEqual(evidence["trace_status"], "not_retained_by_android")

    @unittest.skipUnless(os.environ.get("HALCYON_QA_VISUAL_FIXTURE_DIR"), "requires captured device evidence")
    def test_known_carrier_signal_lines_do_not_invent_tombstone(self):
        folder = Path(os.environ["HALCYON_QA_VISUAL_FIXTURE_DIR"])
        for stamp, victim in (("2026-11-24 23:56:47.244", "9182"), ("2026-11-24 23:57:48.161", "11478")):
            name = stamp.replace(" ", "_").replace(":", "-") + "-pid" + victim
            rows = (folder / name / "matched-system.log").read_text().splitlines()
            self.assertTrue(any("signal 11" in row for row in rows))
            self.assertFalse(native_lines(rows, victim, stamp))

    @unittest.skipUnless(os.environ.get("HALCYON_QA_VISUAL_FIXTURE_DIR"), "requires captured device evidence")
    def test_actual_notification_abort_has_token_and_native_frames(self):
        folder = Path(os.environ["HALCYON_QA_VISUAL_FIXTURE_DIR"])
        source = folder / "2026-11-24_19-25-04.229-pid27797" / "matched-system.log"
        selected = native_lines(source.read_text(encoding="utf8").splitlines(),
                                "27797", "2026-11-24 19:25:04.229")
        self.assertTrue(any("JNI DETECTED ERROR" in line and "FLAG_IMMUTABLE" in line for line in selected))
        self.assertTrue(any("Runtime aborting" in line for line in selected))
        self.assertTrue(any("native: #00 pc" in line and "27797 27904" in line for line in selected))
        self.assertTrue(any("libGameKindred.so" in line for line in selected))



if __name__ == "__main__":
    unittest.main()
