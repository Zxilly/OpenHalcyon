import hashlib
import json
import tempfile
import unittest
from pathlib import Path

from native_replay_health_visual import associate, maximum_matches, owner_head, read_witness
from PIL import Image


class NativeReplayHealthVisualTest(unittest.TestCase):
    def sample(self, actor, team, hp, max_hp, position, visible=True):
        return {"actor": actor, "team": team, "hp": hp, "max_hp": max_hp,
                "position": position, "visible": visible}

    def test_maximum_must_uniquely_identify_visible_seat_on_correct_team(self):
        owner = self.sample(1500, 1, 750, 1000, [0, 0])
        ally = self.sample(1502, 1, 400, 1200, [15, 15])
        enemy = self.sample(1501, 2, 980, 1000, [20, 20])
        observations, isolated = associate([[owner, ally, enemy]] * 4, 0, 1, 1000)
        self.assertEqual(observations[0]["actor"], 1500)
        self.assertTrue(isolated)
        self.assertIsNone(associate([[owner, {**ally, "max_hp": 1000}, enemy]] * 4, 0, 1, 1000))
        self.assertIsNone(associate([[{**owner, "visible": False}, ally, enemy]] * 4, 0, 1, 1000))
        self.assertFalse(associate([[owner, {**ally, "position": [2, 1]}, enemy]] * 4, 0, 1, 1000)[1])

    def test_thin_one_over_a_filled_bar_cannot_widen_other_matching_digits(self):
        self.assertTrue(maximum_matches("424", 4124.60))
        self.assertFalse(maximum_matches("424", 4204.60))
        self.assertFalse(maximum_matches("24", 4124.60))
        self.assertFalse(maximum_matches("2609", 4409.30))

    def test_dark_frame_and_thin_resource_strip_are_not_hp_fill(self):
        image = Image.new("RGB", (2340, 1080), (18, 18, 18))
        self.assertIsNone(owner_head(image))
        image.paste((24, 75, 170), (1019, 238, 1182, 243))
        self.assertEqual(owner_head(image)["fill"], 0)
        image.paste((21, 150, 130), (1019, 222, 1101, 229))
        self.assertGreater(owner_head(image)["fill"], 0.30)

    def test_source_digest_and_cadence_are_bound(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "health-witness.jsonl"
            actors = [self.sample(1500, 1, 600, 1000, [0, 0])]
            path.write_text("\n".join(json.dumps({"tick": tick, "actors": actors}) for tick in (0, 5, 10)))
            sha = hashlib.sha256(path.read_bytes()).hexdigest()
            self.assertEqual(read_witness(path, sha, {1500: 1}, 10), [actors] * 3)
            with self.assertRaisesRegex(ValueError, "digest"):
                read_witness(path, "0" * 64, {1500: 1}, 10)
            with self.assertRaisesRegex(ValueError, "invalid health witness actor"):
                read_witness(path, sha, {1500: 2}, 10)
            with self.assertRaisesRegex(ValueError, "timeline"):
                read_witness(path, sha, {1500: 1}, 20)


if __name__ == "__main__":
    unittest.main()
