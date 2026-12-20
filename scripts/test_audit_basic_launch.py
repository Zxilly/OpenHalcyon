from pathlib import Path
import struct
import tempfile
import unittest

import audit_basic_launch as audit
from audit_vgr_matrix import read_framed_records
from verify_hero_shots import FIRE, PLAY, SPAWN, Hero, RINGO_SPLIT
import verify_wire_contract as wire


FIXTURE = (
    Path(__file__).resolve().parents[1]
    / "crates/game/src/modes/aral/fixtures/basic_launch.tsv"
)


def window(game, start, end):
    rows = []
    for line in FIXTURE.read_text().splitlines():
        if line.startswith("#"):
            continue
        match, index, t, op, body = line.split()
        if int(match) == game and start <= int(index) <= end:
            rows.append((float(t), int(op, 16), bytes.fromhex(body)))
    if not rows:
        raise AssertionError((game, start, end))
    return rows


def spawn(actor, slot, hero=None, speed=1.099):
    opcode = wire.OP_HERO_SPAWN if hero else wire.OP_ENTITY_SPAWN
    offset = wire.HERO_SLOT_OFFSET if hero else wire.ENTITY_SLOT_OFFSET
    body = bytearray(offset + 1)
    SPAWN.pack_into(body, 0, hero or 287, 0, actor)
    if hero:
        struct.pack_into(">fff", body, 98, speed, 0, 0)
    body[offset] = slot
    return 0.0, opcode, bytes(body)


def scene(speed=1.099):
    return [spawn(1503, 19, Hero.RINGO, speed), spawn(1504, 20), spawn(1500, 16)]


class LaunchTest(unittest.TestCase):
    def test_original_timed_shots_and_stamina_phase(self):
        cases = [
            (0, 26837, 26910, 1.198, audit.Motion.NONE, audit.Phase.AFTER, 2, 122),
            (4, 5749, 5832, 1.099, audit.Motion.STOP, audit.Phase.AFTER, 2, 89),
            (4, 6607, 6636, 1.099, audit.Motion.STOP, audit.Phase.BEFORE, 1, 89),
            (4, 11387, 11416, 1.532, audit.Motion.STOP, audit.Phase.BEFORE, 0, 91),
            (4, 66601, 66637, 1.563, audit.Motion.NONE, audit.Phase.AFTER, 1, 89),
        ]
        for g, start, end, speed, motion, phase, samples, operand in cases:
            with self.subTest(start=start):
                header = (
                    scene(speed)
                    if g
                    else [spawn(1500, 16, Hero.IDRIS, speed), spawn(1504, 20)]
                )
                result = audit.audit(header + window(g, start, end))
                (fire,) = result.launches
                self.assertEqual((fire.samples, fire.operand), (samples, operand))
                self.assertEqual(
                    (fire.play.motion, result.phase(fire.play)), (motion, phase)
                )
                self.assertFalse(result.missing or result.extra)

    def test_death_does_not_replace_the_target_or_erase_its_launch(self):
        rows = scene() + [spawn(3507, 22)] + window(4, 4397, 4461)
        result = audit.audit(rows)
        (fire,) = result.launches
        self.assertEqual(result.missing, {"superseded": 1})
        self.assertTrue(fire.target_died)
        self.assertEqual((fire.play.selector, fire.operand, fire.samples), (8, 91, 2))
        self.assertAlmostEqual(fire.play.speed, 1.399)
        # The same slot assigned to a new actor invalidates the old play.
        reuse = list(spawn(3750, 22))
        reuse[0] = rows[-3][0]
        result = audit.audit(rows[:-2] + [reuse] + rows[-2:])
        self.assertFalse(result.launches)
        self.assertEqual(result.extra["unpaired"], 1)

    def test_speed_changes_after_play_do_not_retime_the_attack(self):
        play, fire = window(4, 5794, 5832)[::2]
        actor = 1503
        level = (1, wire.OP_LEVEL_UP, struct.pack(">II", actor, 2))

        def change(t, amount, layer, mode):
            return (
                t,
                wire.OP_MOD_ATTR,
                struct.pack(">IIfBBB", actor, 0, amount, 15, layer, mode),
            )

        result = audit.audit(
            scene()
            + [
                level,
                change(2, 0.5, 1, 0),
                change(3, 0.25, 1, 1),
                change(4, -0.2, 2, 0),
                play,
                change(play[0], 0.5, 1, 0),
                fire,
            ]
        )
        (entry,) = result.launches
        self.assertAlmostEqual(entry.play.speed, (1.099 + 0.033 * 2 + 0.25) * 0.8)
        self.assertEqual(result.phase(entry.play), audit.Phase.UNKNOWN)

    def test_only_one_matching_launch_with_witnessed_slots(self):
        play, _, fire = window(4, 5794, 5832)
        projectile, muzzle, value, operand, owner, source, dest = FIRE.unpack_from(
            fire[2]
        )

        def shot(profile=muzzle, kind=operand, slot=dest, via=source):
            body = FIRE.pack(projectile, profile, value, kind, owner, via, slot)
            return fire[0], wire.OP_FIRE_PROJ, body

        result = audit.audit(
            scene()
            + [
                play,
                shot(*RINGO_SPLIT, slot=16),
                shot(slot=16),
                shot(slot=99),
                shot(profile=0),
                shot(via=20),
                fire,
                fire,
            ]
        )
        self.assertEqual(len(result.launches), 1)
        self.assertEqual(
            result.extra,
            {
                "Ringo secondary": 1,
                "mismatch": 2,
                "unknown target": 1,
                "invalid fields": 1,
                "reused projectile": 1,
            },
        )

    def test_expired_cancelled_unknown_and_out_of_order(self):
        play, _, fire = window(4, 5794, 5832)
        actor, _, selector = PLAY.unpack_from(play[2])
        cancel = (play[0], wire.OP_CANCEL_ABILITY, struct.pack(">II", actor, selector))
        stopped = audit.audit(scene() + [play, cancel, fire])
        self.assertEqual(stopped.missing, {"cancelled": 1})
        self.assertFalse(stopped.launches)
        late = audit.audit(scene() + [play, (play[0] + 1, *fire[1:])])
        self.assertEqual(late.extra, {"late": 1})
        self.assertFalse(late.launches)
        self.assertEqual(audit.audit([play, fire]).extra, {"unknown owner": 1})
        with self.assertRaisesRegex(ValueError, "record time"):
            audit.audit([fire, play])

    def test_vgr_reader_rejects_truncated_tail(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "sample.vgr"
            payload = b"".join(
                struct.pack(">fIH", t, len(body) + 2, op) + body
                for t, op, body in scene() + window(4, 6607, 6636)
            )
            path.write_bytes(payload)
            records = read_framed_records(path, strict=True)
            report = audit.audit((t, op, body) for _, _, t, op, body in records)
            self.assertEqual(len(report.launches), 1)
            path.write_bytes(payload[:-1])
            with self.assertRaisesRegex(ValueError, "truncated"):
                audit.main([str(path)])


if __name__ == "__main__":
    unittest.main()
