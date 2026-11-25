"""Host-only tests for the unattended native replay campaign."""

from argparse import Namespace
import hashlib
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import run_native_replay_campaign as campaign

ROOM_A = "10000000-0000-0000-0000-000000000001"
ROOM_B = "10000000-0000-0000-0000-000000000002"


class CampaignTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        base = Path(temporary.name)
        self.output = base / "output"
        self.corpus = base / "source"
        self.corpus.mkdir()
        archive = {"seed": 20261125, "mode": "blitz_bots_solo", "complete": True,
                   "matches": [{"outcome": {"room": room, "world_seed": seed}}
                               for seed, room in enumerate((campaign.F4FA, ROOM_A, ROOM_B))]}
        campaign.save(self.corpus / "campaign.json", archive)
        self.args = Namespace(output=self.output, corpus=[self.corpus, self.corpus],
                              seed=[20261125], limit=1, follow=False, job_mib=1, free_mib=1,
                              retain_mib=100, keep_accepted=False, acknowledge=None)

    def finish(self, args, job_dir, room, source, archive, outcome, transition):
        self.assertFalse(job_dir.exists())
        job_dir.mkdir()
        capture = job_dir / "device"
        capture.mkdir()
        (capture / "raw.tmp").write_bytes(b"retention fixture")
        (capture / "device-result.json").touch()
        (job_dir / "acceptance.json").touch()
        transition("device")
        transition("acceptance")
        transition("accepted")

    def test_deduplicates_rooms_and_prunes_only_after_acceptance(self):
        with patch.object(campaign, "run_job", side_effect=self.finish) as run_job:
            self.assertEqual(campaign.run(self.args), 1)
            self.assertEqual(campaign.run(self.args), 1)
            self.assertEqual(campaign.run(self.args), 0)
        self.assertEqual([args[2] for (args, _) in run_job.call_args_list], [ROOM_A, ROOM_B])
        rooms = campaign.read(self.output / "progress.json")["jobs"]
        self.assertEqual({room: row["status"] for room, row in rooms.items()},
                         {ROOM_A: "accepted", ROOM_B: "accepted"})
        self.assertTrue((self.output / ROOM_A / "device/device-result.json").is_file())
        self.assertFalse((self.output / ROOM_A / "device/raw.tmp").exists())

    def test_health_witness_is_bound_to_the_room_and_exact_source_bytes(self):
        source = self.corpus / ROOM_A
        source.mkdir()
        witness = source / "health-witness.jsonl"
        witness.write_bytes(b'{"tick":0,"actors":[]}\n')
        sha = hashlib.sha256(witness.read_bytes()).hexdigest()
        manifest = {"matches": [{"outcome": {"room": ROOM_A}, "health_witness_sha256": sha}]}
        self.output.mkdir()
        self.assertEqual(campaign.bind_health_witness(manifest, ROOM_B, source, self.output), {})
        receipt = campaign.bind_health_witness(manifest, ROOM_A, source, self.output)
        self.assertEqual(receipt["health_witness_sha256"], sha)
        self.assertEqual(Path(receipt["health_witness"]).read_bytes(), witness.read_bytes())
        witness.write_bytes(b'{"tick":1,"actors":[]}\n')
        with self.assertRaisesRegex(ValueError, "health witness hash mismatch"):
            campaign.bind_health_witness(manifest, ROOM_A, source, self.output)

    def test_fixed_corpus_dispatches_only_the_reviewed_archive_bytes(self):
        audit = self.corpus / "audit.json"
        bundles = self.corpus / "bundles"
        bundles.mkdir()
        source = bundles / f"{ROOM_A}.ohreplay.zip"
        source.write_bytes(b"reviewed fixture archive")
        digest = hashlib.sha256(source.read_bytes()).hexdigest()
        campaign.save(audit, {"verified_rooms": 1, "matches": [{
            "room": ROOM_A, "bundle": str(source), "bundle_sha256": digest,
            "zone_audit": {"anomalies": []},
        }]})
        self.args.approved_bundle_entries = campaign.approved_bundles(audit)
        copy = self.corpus / "copy.zip"
        log = self.corpus / "copy.log"
        campaign.prepare_bundle(self.args, ROOM_A, None, copy, None, log)
        self.assertEqual(source.read_bytes(), copy.read_bytes())
        source.write_bytes(b"different fixture contents")
        with self.assertRaisesRegex(ValueError, "independently approved SHA-256"):
            campaign.prepare_bundle(self.args, ROOM_A, None, copy, None, log)

    def test_fixed_corpus_preserves_unselected_generated_rooms(self):
        self.args.corpus_only = True
        self.args.limit = None
        with (patch.object(campaign, "run_job", side_effect=self.finish) as runner,
              patch.object(campaign, "generated_roots") as generated):
            self.assertEqual(campaign.run(self.args), 2)
            self.assertEqual(campaign.run(self.args), 0)
        generated.assert_not_called()
        self.assertEqual([call.args[2] for call in runner.call_args_list], [ROOM_A, ROOM_B])

    def test_failure_stops_and_never_replays_the_same_room(self):
        def fail(args, job_dir, room, source, archive, outcome, transition):
            job_dir.mkdir()
            (job_dir / "failure.txt").touch()
            transition("device")
            raise ValueError("device lost")

        with patch.object(campaign, "run_job", side_effect=fail):
            with self.assertRaisesRegex(ValueError, "failed in device"):
                campaign.run(self.args)
        with patch.object(campaign, "run_job", side_effect=self.finish) as run_job:
            with self.assertRaisesRegex(ValueError, "paused"):
                campaign.run(self.args)
            run_job.assert_not_called()
            self.args.acknowledge = ROOM_A
            self.assertEqual(campaign.run(self.args), 1)
            self.assertEqual(run_job.call_args.args[2], ROOM_B)
        self.assertTrue((self.output / ROOM_A / "failure.txt").is_file())

    def test_skips_room_previously_witnessed_elsewhere(self):
        self.args.exclude_room = [ROOM_A]
        with patch.object(campaign, "run_job", side_effect=self.finish) as run_job:
            self.assertEqual(campaign.run(self.args), 1)
            self.assertEqual(run_job.call_args.args[2], ROOM_B)

    def test_adopts_evidenced_job_without_device_launch(self):
        job_dir = self.output / ROOM_A
        (job_dir / "device").mkdir(parents=True)
        (job_dir / "device/device-result.json").touch()
        self.args.adopt_job = job_dir / "job.json"
        self.args.keep_accepted = True

        def accept(args, adopted, room, source, archive, outcome, transition):
            self.assertEqual(adopted, job_dir)
            transition("acceptance")
            transition("accepted")

        with patch.object(campaign, "adopt_job", side_effect=accept) as adopt:
            with patch.object(campaign, "run_job") as run_job:
                self.assertEqual(campaign.run(self.args), 1)
                adopt.assert_called_once()
                run_job.assert_not_called()
                with self.assertRaisesRegex(ValueError, "already has persisted campaign state"):
                    campaign.run(self.args)
        record = campaign.read(self.output / "progress.json")["jobs"][ROOM_A]
        self.assertEqual(record["status"], "accepted")

    def test_explicit_room_in_fresh_regression_root(self):
        self.args.room = ROOM_B
        self.args.limit = None
        with patch.object(campaign, "run_job", side_effect=self.finish) as run_job:
            self.assertEqual(campaign.run(self.args), 1)
            self.assertEqual(run_job.call_args.args[2], ROOM_B)
        self.assertNotIn(ROOM_A, campaign.read(self.output / "progress.json")["jobs"])

    def test_unclean_restart_pauses_before_device(self):
        self.output.mkdir()
        campaign.save(self.output / "progress.json",
                      {"version": 1, "jobs": {ROOM_A: {"status": "device"}}})
        with patch.object(campaign, "run_job") as run_job:
            with self.assertRaisesRegex(ValueError, "paused"):
                campaign.run(self.args)
            run_job.assert_not_called()
        record = campaign.read(self.output / "progress.json")["jobs"][ROOM_A]
        self.assertEqual(record["status"], "failed")
        self.assertIn("interrupted in device", record["reason"])

    def test_failure_callback_claim_is_durable_and_never_retried(self):
        self.output.mkdir()
        self.args.failure_callback = self.corpus / "trusted callback.py"
        self.args.callback_timeout = 10
        record = {"status": "failed", "reason": "load did not complete"}
        with patch.object(campaign, "invoke", side_effect=OSError("callback launch failed")) as invoke:
            campaign.publish_failure(self.args, self.output, ROOM_A, record)
            campaign.publish_failure(self.args, self.output, ROOM_A, record)
        invoke.assert_called_once()
        command, log, _ = invoke.call_args.args
        receipt = self.output / ROOM_A / "failure.json"
        self.assertEqual(command[-2:], [str(self.args.failure_callback), str(receipt)])
        self.assertEqual(log.name, "failure-callback.log")
        self.assertEqual(campaign.read(receipt)["room"], ROOM_A)
        self.assertEqual(campaign.read(receipt.parent / "failure-callback.json")["status"], "failed")

    def test_producer_publishes_only_after_verification_and_retires(self):
        self.output.mkdir()
        self.args.produce_from = 20261125
        self.args.producer_mib = 1
        self.args.producer_timeout = 1
        self.args.host_timeout = 1
        state = {"jobs": {}}
        state_file = self.output / "progress.json"
        new_room = "10000000-0000-0000-0000-000000000003"

        def producer(command, log, timeout, environment=None):
            if environment:
                self.assertEqual(environment["HALCYON_QA_HERO_CAMPAIGN_SEED"], "20261126")
                staging = Path(environment["HALCYON_QA_HERO_CAMPAIGN_DIR"])
                (staging / new_room).mkdir(parents=True)
                campaign.save(staging / "campaign.json",
                              {"seed": 20261126, "complete": True, "mode": "blitz_bots_solo",
                               "matches": [{"outcome": {"room": new_room}}]})
                log.touch()
            else:
                self.assertFalse(campaign.generated_roots(self.output))
                campaign.save(log, {"seed": 20261126})

        with patch.object(campaign, "invoke", side_effect=producer):
            campaign.produce(self.args, self.output, state, state_file)
        published, = campaign.generated_roots(self.output)
        self.assertEqual(published.name, "seed-20261126")
        self.assertEqual(state["next_seed"], 20261127)
        campaign.retire_generated(self.output, {new_room: {"status": "accepted"}})
        self.assertFalse(published.exists())
        self.assertEqual(campaign.read(self.output / "seeds/seed-20261126.json")["rooms"], [new_room])

    def test_pause_file_stops_at_boundary_without_scheduling(self):
        self.output.mkdir()
        (self.output / "pause-requested").touch()
        with patch.object(campaign, "run_job") as run_job:
            self.assertEqual(campaign.run(self.args), 0)
            run_job.assert_not_called()

    def test_limit_prevents_launch(self):
        self.args.retain_mib = 1
        self.args.job_mib = 2
        with patch.object(campaign, "run_job") as run_job:
            with self.assertRaisesRegex(ValueError, "retention budget"):
                campaign.run(self.args)
            run_job.assert_not_called()

    def test_compacts_accepted_visual_evidence(self):
        device = self.output / "device"
        device.mkdir(parents=True)
        for filename in ("first.png", "last.png", "settled.png", "recovery.png", "recovery.xml"):
            (device / filename).write_bytes(filename.encode())
        (device / "frames.jsonl").write_text(
            '{"scene":"hud","image":"first.png"}\n'
            '{"scene":"hud","image":"last.png"}\n'
            '{"scene":"settled","image":"settled.png"}\n', encoding="utf-8")
        campaign.keep_visual_evidence(self.output, {
            "playback_frames": "frames.jsonl",
            "restore": "recovery.png",
            "restore_ui": "recovery.xml",
        })
        evidence = self.output / "evidence"
        self.assertEqual((evidence / "playback-first-hud.png").read_bytes(), b"first.png")
        self.assertEqual((evidence / "playback-last-hud.png").read_bytes(), b"last.png")
        self.assertEqual((evidence / "playback-settlement.png").read_bytes(), b"settled.png")
        self.assertEqual((evidence / "restore.png").read_bytes(), b"recovery.png")
        self.assertEqual((evidence / "restore.xml").read_bytes(), b"recovery.xml")
        with self.assertRaisesRegex(ValueError, "outside the capture"):
            campaign.keep_visual_evidence(self.output, {"restore": "../evidence/restore.png"})

    def test_cleanup_is_only_scheduled_after_independent_acceptance(self):
        device = self.output / "device"
        device.mkdir(parents=True)
        campaign.save(device / "device-result.json", {
            "version": 1, "room": ROOM_A, "status": "completed", "controller_files": ["owned"],
        })
        self.args.keep_accepted = True
        self.args.runner = Path("runner.py")
        self.args.acceptor = Path("acceptor.py")
        self.args.host_timeout = 1
        phases = []

        def accept(command, log, timeout):
            if "--job" in command:
                campaign.save(self.output / "acceptance.json", {
                    "version": 1, "room": ROOM_A, "status": "accepted",
                })
            else:
                self.assertEqual(phases, ["acceptance", "cleanup"])

        with patch.object(campaign, "invoke", side_effect=accept) as invoke:
            campaign.accept_job(self.args, self.output, ROOM_A, phases.append)
            self.assertEqual([call.args[0][-2] for call in invoke.call_args_list], ["--job", "--cleanup-job"])
            self.assertEqual(phases, ["acceptance", "cleanup", "accepted"])

    def test_acceptance_must_be_bound(self):
        with self.assertRaisesRegex(ValueError, "missing accepted receipt"):
            campaign.classify({"version": 1, "status": "accepted", "room": ROOM_B}, ROOM_A, "accepted")


if __name__ == "__main__":
    unittest.main()
