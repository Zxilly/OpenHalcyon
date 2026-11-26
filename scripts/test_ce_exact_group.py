import os
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch
from uuid import UUID

from ce_exact_group import acceptance_coverage, accepted_seat_counts, exact_offer, protect_session, run


class ExactOfferTests(unittest.TestCase):
    def setUp(self):
        self.players = {str(UUID(int=i)) for i in range(1, 7)}
        self.match = str(UUID(int=255))
        self.offers = [
            {"isValid": False, "matchId": self.match, "ttl": 50,
             "responses": [{"playerUuid": player.replace("-", "").upper()}]}
            for player in sorted(self.players)
        ]

    def test_split_roster_before_first_accept(self):
        self.offers[0]["matchId"] = self.match.replace("-", "").upper()
        self.assertEqual(exact_offer(self.offers, self.players), self.match)

    def test_acceptance_uses_matching_rows_and_typed_status(self):
        listed = [{"playerUUID": player, "response": response}
                  for player, response in zip(sorted(self.players), [1, 0, 1, True, 1, 1])]
        offers = [{"matchId": self.match, "responses": listed},
                  {"matchId": str(UUID(int=11)), "responses": listed}]
        self.assertEqual(acceptance_coverage(offers, self.match, self.players), [[0, 1], None])
        self.assertEqual(accepted_seat_counts(offers, self.match, self.players), [4, None])

    def test_ambiguous_or_foreign_seat(self):
        self.offers[0]["responses"].append({"playerUUID": str(UUID(int=11))})
        self.assertIsNone(exact_offer(self.offers, self.players))

    def test_missing_seat(self):
        self.offers[0]["responses"] = []
        self.assertIsNone(exact_offer(self.offers, self.players))

    def test_expired_and_wrong_match(self):
        self.offers[0]["ttl"] = 0
        self.assertIsNone(exact_offer(self.offers, self.players))

    def test_rejected_cached_update_reports_failure_without_queueing(self):
        with TemporaryDirectory() as folder:
            cache = Path(folder) / "cohort"
            cache.write_text(json.dumps([
                {"origin": "https://example.test", "token": "test-token",
                 "player": player, "handle": f"4000_qa{index}"}
                for index, player in enumerate(sorted(self.players))
            ]))
            receipt = {}
            with (patch("ce_exact_group.open_bootstrap", return_value=(None, None, 200)),
                  patch("ce_exact_group.protect_session", side_effect=lambda data, **_: data),
                  patch("ce_exact_group.save_sessions"),
                  patch("ce_exact_group.Seat.update", return_value={}),
                  patch("ce_exact_group.Seat.join") as join):
                run("unused", "blitz_pvp_pure", receipt, session_file=cache)
            self.assertEqual(receipt["status"], "cached-sessions-update-failed")
            self.assertEqual(receipt["cached_initial_states"], [None] * 6)
            join.assert_not_called()
        self.offers[0]["ttl"] = 50
        self.offers[0]["matchId"] = str(UUID(int=11))
        self.assertIsNone(exact_offer(self.offers, self.players))


@unittest.skipUnless(os.name == "nt", "Windows DPAPI")
class SessionProtectionTests(unittest.TestCase):
    def test_current_user_roundtrip(self):
        data = b"synthetic six-seat session test"
        sealed = protect_session(data)
        self.assertNotEqual(sealed, data)
        self.assertEqual(protect_session(sealed, decrypt=True), data)


if __name__ == "__main__":
    unittest.main()
