"""Validate the failure-only Codex launch contract without launching a model."""

import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import diagnose_native_replay_failure as diagnostic


class DiagnosticTests(unittest.TestCase):
    def test_starts_isolated_model_only_from_failed_receipt(self):
        room = "10000000-0000-0000-0000-000000000001"
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            executable = root / "fake-codex.exe"
            executable.touch()
            job = root / room
            job.mkdir()
            receipt = job / "failure.json"
            failure = {"version": 1, "room": room, "status": "accepted", "seed": 10,
                       "reason": "PRIVATE FULL MESSAGE"}
            receipt.write_text(json.dumps(failure), encoding="utf-8")
            env = {"OH_NATIVE_REPLAY_CODEX_EXE": str(executable),
                   "OH_NATIVE_REPLAY_TRIAGE_WORKTREES": str(root)}
            with patch.dict(os.environ, env), patch.object(diagnostic.subprocess, "run") as invoke:
                with self.assertRaises(ValueError):
                    diagnostic.main(receipt)
                invoke.assert_not_called()
                failure.update(status="failed", phase="device")
                receipt.write_text(json.dumps(failure), encoding="utf-8")
                diagnostic.main(receipt)
                git_call, model_call = invoke.call_args_list
                self.assertIn("--detach", git_call.args[0])
                self.assertIn("gpt-6.2-sol", model_call.args[0])
                self.assertIn("workspace-write", model_call.args[0])
                self.assertIn("sandbox_workspace_write.network_access=false", model_call.args[0])
                self.assertFalse(model_call.kwargs["shell"])
                self.assertNotIn("PRIVATE FULL MESSAGE", model_call.kwargs["input"])


if __name__ == "__main__":
    unittest.main()
