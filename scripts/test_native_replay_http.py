import json
from pathlib import Path
from subprocess import CompletedProcess
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from native_replay_http import ReplayHttp, ReplayHttpError


class ReplayHttpTests(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.token = "sample-private-bearer_" + "x" * 24
        token = Path(temp.name) / "api-token"
        token.write_text(self.token, encoding="ascii")
        self.api = ReplayHttp(token)
        self.archive = token.with_name("fixture.ohreplay.zip")
        self.archive.write_bytes(b"ordinary typed fixture")
        self.digest = "a" * 64
        self.room = "75ff7fff-7ffb-eef7-3604-bb049b25d7f9"

    def test_loopback_fixed_and_secret_is_passed_via_stdin(self):
        state = {"version": 1, "mounted": False}
        result = CompletedProcess([], 0, json.dumps(state).encode() + b"\n200", b"")
        with patch("native_replay_http.subprocess.run", return_value=result) as curl:
            self.assertEqual(self.api.state(), state)
        self.assertIn("http://127.0.0.1:17851/v1/state", curl.call_args.args[0])
        self.assertNotIn(self.token, " ".join(curl.call_args.args[0]))
        self.assertIn(self.token.encode(), curl.call_args.kwargs["input"])

    def test_binary_get_is_unmodified_and_http_errors_do_not_echo_bodies(self):
        result = CompletedProcess([], 0, b"binary\narchive\n200", b"")
        with patch("native_replay_http.subprocess.run", return_value=result):
            self.assertEqual(self.api.staged(self.digest), b"binary\narchive")
        result = CompletedProcess([], 0, b"private error text\n409", b"")
        with patch("native_replay_http.subprocess.run", return_value=result):
            with self.assertRaises(ReplayHttpError) as raised:
                self.api.restore()
        self.assertEqual(raised.exception.status, 409)
        self.assertNotIn("private error text", str(raised.exception))

    def test_durable_staging_requires_exact_archive_identity(self):
        desired = {"sha256": self.digest, "match_uuid": self.room, "terminal_tick": 2531, "chunks": 13}
        empty = {"version": 1, "mounted": False, "staged": None}
        ready = dict(empty, staged=desired)
        with (patch.object(self.api, "state", side_effect=[empty, ready]),
              patch.object(self.api, "stage", return_value=desired) as upload):
            self.assertEqual(self.api.stage_verified(self.archive, self.room, self.digest, 13, 2531), ready)
        upload.assert_called_once_with(self.digest, self.archive)
        with (patch.object(self.api, "state", return_value=empty),
              patch.object(self.api, "stage", return_value=dict(desired, chunks=12))):
            with self.assertRaisesRegex(ValueError, "unexpected staged archive identity"):
                self.api.stage_verified(self.archive, self.room, self.digest, 13, 2531)


if __name__ == "__main__":
    unittest.main()
