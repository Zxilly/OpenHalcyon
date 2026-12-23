from dataclasses import asdict
import hashlib
import json
from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest

from protocol_parity import replay
from verify_aral_seats import Index, TeamEvents, verify
import verify_match_outcome


# Frozen 8033dd36. Reim dies one tick before the first hidden frost hit.
HIDE = bytes.fromhex("000005e002010000000000000000")
DEATH = bytes.fromhex("000005e1000005dc000000000000")
FIRST = bytes.fromhex("000005e0000005e1c2aabe5000100100000000000000")
SECOND = bytes.fromhex("000005e0000005e1c22abe5000100100000000000000")
# Frozen ff8a37e1, tick 4151. The enemy team never sees camera 3065.
GRANT = bytes.fromhex("000005e00000020e000007d10000")
USE = bytes.fromhex("000005e0000007d1ffffffffc199d97fc02f002d0100")
CAMERA = bytes.fromhex(
    "00000188c10b41da00000bf9c199d97f3d192e1fc02f002d3f7fed7e00000000"
    "bcc2af2600000000000000000000000000000000000000000000000000000000"
    "0000000000000000000000000000000000000000000000000101010101010101"
    "00000100000000000000000000000000000005e0cf010001ff0200000000"
)
AURA = bytes.fromhex("00000bf9000005e0bc000000835f011f000000000000")
NEUTRAL = bytes.fromhex("00000bf900010000000000000000")
ENEMY = bytes.fromhex("00000bf901010000000000000000")
FRIENDLY = bytes.fromhex("00000bf902010f00000000000000")
HEROES = range(1500, 1506)
# ARAL 00 #35208..12, with the original Travel balance.
STORM_ORIGINAL = [
    (0x043E, "000005df000005e040000000213003db000000000000"),
    (0x041C, "000005dfffffffffbf00000012010000000000000000"),
    (0x043E, "000005e0000005df3e0000002132003e000000000000"),
    (0x043E, "000005df000005e03e0000002133003e000000000000"),
    (0x041E, "000005df000005e0c2f2cec8000a0100000000000000"),
]
# Hosted ff8a37e1. All six seats have the warning, strike and 041C.
# Only the defenders have the flash, pair of 62s and 041E.
STORM_LAUNCH = [
    (7576, 0x043E, "000005dd000005e046330000924f03d6000000000000"),
    (7635, 0x03F2,
     "0000019e8e2c73de00009caec27f7e793d192e1f418110ce3f51fc6400000000"
     "3f126e3c00000000000000000000000000000000000000000000000000000000"
     "0000000000000000000000000000000000000000000000000101010101010101"
     "00000100000000000000000000000000000005e0e2010001ff0200000000"),
    (7635, 0x043E, "00009cae000005e0bc000000927403d7000000000000"),
]
STORM_HIDE = (7384, 0x042B, "000005dd02010000000000000000")
STORM_IMPACT = [
    (7651, 0x043E, "000005dd000005e040000000928703db000000000000"),
    (7651, 0x041C, "000005ddffffffffbf00000012010000000000000000"),
    (7651, 0x043E, "000005e0000005dd3e0000009288003e000000000000"),
    (7651, 0x043E, "000005dd000005e03e0000009289003e000000000000"),
    (7651, 0x041E, "000005dd000005e0c33a1f27000a0100000000000000"),
]
# Hosted ff8a37e1. Varya's second attack lands on 1501 in view of all six
# seats and bounces to 1503 in brush. Only the defenders have 964 and 041E.
CHAIN_REVEAL = (3822, 0x043E, "000005e0000005e040660001a019003d000000000000")
CHAIN_FIRST = (3822, 0x043F, "000005dd000005e03666000085c803c300010000000000000000000005e00000000100000000")
CHAIN_BOUNCE = (3822, 0x043F, "000005df000005e03666000085c903c400010000000000000000000005dd0000000000000000")
CHAIN_LOSS = (3822, 0x041C, "000005dfffffffffbf00000012010000000000000000")
CHAIN_IMPACT = (3822, 0x041E, "000005df000005e0c2b16b1000000100000000000000")
CHAIN_HIDE = (3700, 0x042B, "000005df02010000000000000000")
# ff8a37e1. Lorelai's Fish Food child 40111 is visible in all six
# deliveries. After tick 8408 only the defending team sees hits on 1502.
FISH_LAUNCH = [
    (8277, 0x0416, "000005df40218a530000000040925953000000000000"),
    (8277, 0x042E, "000005dfc0ca88fc4005a79a0000"),
    (8277, 0x043E, "000005df000005df40660000973c003d000000000000"),
    (8277, 0x03F2,
     "0000019a2ca2e7ea00009caf40218a533d192e1f409259533f76797580000000"
     "3e8a5ded00000000000000000000000000000000000000000000000000000000"
     "0000000000000000000000000000000000000000000000000101010101010101"
     "00010000000000000000000000000000000005dfdf010001ff0100000000"),
    (8277, 0x043E, "00009caf00009caf40660000973e003d000000000000"),
    (8277, 0x043E, "00009caf000005df3a660000973d03b5000000000000"),
    (8293, 0x043E, "00009caf000005df48000000974503b6000000000000"),
]
FISH_SHARED = [
    (8393, 0x043E, "000005df000005de3e0000000f70003e000000000000"),
    (8393, 0x043E, "000005de000005df3e0000000f71003e000000000000"),
    (8393, 0x041E, "000005de000005dfc1a9ffac01ca0100000000000000"),
]
FISH_CASTER = [
    (8402, 0x042B, "000005de01010700000000000000"),
    (8408, 0x042B, "000005de01010000000000000000"),
]
FISH_DEFENDERS = [
    (8338, 0x042B, "000005df02010100000000000000"),
    (8408, 0x042B, "000005de02010f00000000000000"),
    (8421, 0x043E, "000005df000005de3e0000000f74003e000000000000"),
    (8421, 0x043E, "000005de000005df3e0000000f75003e000000000000"),
    (8421, 0x041E, "000005de000005dfc1a9ffac01ca0100000000000000"),
]


def fragments(camera):
    if camera:
        teams, templates = (1, 1, 2, 1, 2, 2), (273, 268, 269, 409, 413, 275)
        viewer = 1503
    else:
        teams, templates = (1, 2, 1, 2, 1, 2), (915, 420, 285, 436, 925, 266)
        viewer = 1501
    mode = b"*GameMode_Aral_Casual*".ljust(64, b"\0")
    spawns = [
        (0, 0x03F3, struct.pack(">IIII734x", template, 0, actor, team))
        for template, actor, team in zip(templates, HEROES, teams, strict=True)
    ]
    report = bytearray(1614)
    struct.pack_into(">6I", report, 0, *HEROES)
    struct.pack_into(">6B", report, 64, *teams)
    report[1580:1582] = bytes((1, 2))
    if camera:
        report[628] = 1
    else:
        report[116:120] = report[244:248] = bytes.fromhex("43000ebc")
    streams = {}
    for actor, team in zip(HEROES, teams, strict=True):
        settings = struct.pack(">I28x64s4xBx", actor, mode, team)
        rows = [(0, 0x03E9, settings), (0, 0x046F, mode + bytes(6)), *spawns]
        if camera:
            rows.append((0, 0x043D, GRANT))
            if team == 2:
                rows.extend([
                    (4151, 0x044C, USE), (4151, 0x03F2, CAMERA), (4151, 0x043E, AURA),
                    (4151, 0x042B, NEUTRAL), (4151, 0x042B, ENEMY), (4151, 0x042B, FRIENDLY),
                ])
        else:
            if team == 2:
                rows.append((9044, 0x042B, HIDE))
            rows.append((9046, 0x0430, DEATH))
            if team == 1:
                rows.extend([(9047, 0x041E, FIRST), (9054, 0x041E, SECOND)])
        rows.extend([(9100, 0x048D, bytes(report)), (9100, 0x03F1, bytes.fromhex("000000010200"))])
        streams[actor] = rows
    return viewer, streams


def write(root, viewer, streams):
    seats = root / "outcome-seats"
    seats.mkdir(exist_ok=True)
    digests = []
    live = root / "live.vgr"
    for actor in HEROES:
        payload = b"".join(
            struct.pack(">fIH", tick / 20, len(b) + 2, op) + b
            for tick, op, b in streams[actor]
        )
        path = live if actor == viewer else seats / f"{actor}.vgr"
        path.write_bytes(payload)
        digests.append(hashlib.sha256(payload).hexdigest())
    (seats / "index.json").write_text(json.dumps(asdict(Index(viewer, digests))), encoding="utf-8")
    return live


def changed(body, offset, value):
    return body[:offset] + bytes((value,)) + body[offset + 1:]


def private_hit(source, total, school, shared, caster, defenders, *, ff8a=False):
    # Use a defender as the primary receiver. The attacker's incomplete
    # view must still pass a separate reconstruction of the same report.
    _, streams = fragments(ff8a)
    templates = (273, 268, 269, 409, 413, 275) if ff8a else (925, 275, 260, 440, 249, 243)
    side = streams[source][0][2][100]
    for actor, rows in streams.items():
        for i, template in enumerate(templates, 2):
            rows[i] = (0, 0x03F3, struct.pack(">I", template) + rows[i][2][4:])
        report = bytearray(rows[-2][2])
        report[628] = 0
        report[116:120] = report[244:248] = bytes(4)
        column = 96 + (source - 1500) * 4
        for offset in (column, column + 64 * (school + 1)):
            report[offset:offset + 4] = bytes.fromhex(total)
        attacks = caster if rows[0][2][100] == side else defenders
        evidence = sorted([*shared, *attacks], key=lambda r: r[0])
        rows[8:-2] = [(tick, op, bytes.fromhex(body)) for tick, op, body in evidence]
        rows[-2:] = [(9600, 0x048D, bytes(report)), (9600, *rows[-1][1:])]
    viewer = next(a for a, rows in streams.items() if rows[0][2][100] != side)
    return viewer, streams


def fish_hit(launch=FISH_LAUNCH, shared=FISH_SHARED, caster=FISH_CASTER, defenders=FISH_DEFENDERS):
    return private_hit(1503, "4229ffac", 1, [*launch, *shared], caster, defenders, ff8a=True)


def storm_hit(launch=STORM_LAUNCH, caster=(STORM_HIDE, STORM_IMPACT[1]), defenders=STORM_IMPACT):
    return private_hit(1504, "433a1f27", 1, launch, caster, defenders, ff8a=True)


def chain_hit(total="42b16b10", shared=(CHAIN_REVEAL, CHAIN_FIRST), caster=(CHAIN_HIDE, CHAIN_LOSS),
              defenders=(CHAIN_BOUNCE, CHAIN_LOSS, CHAIN_IMPACT)):
    return private_hit(1504, total, 1, shared, caster, defenders, ff8a=True)


def edited(row, offset, value):
    return (*row[:2], changed(bytes.fromhex(row[2]), offset, value).hex())


def frost_hit():
    # Hosted 8033dd36. Reim is alive and loses sight of Celeste on
    # the sixth Frostguard pulse. All seats see the fortified gain.
    viewer, streams = fragments(False)
    for rows in streams.values():
        report = bytearray(rows[-2][2])
        report[116:120] = bytes.fromhex("436655e3")
        report[180:184] = bytes.fromhex("42952dbe")
        report[244:248] = bytes.fromhex("431bbf04")
        rows[-2] = (9100, 0x048D, bytes(report))
        defenders = rows[0][2][100] == 1
        events = [
            (1620, 0x041E, bytes.fromhex("000005de000005e1c2952dbe00050000000000000000")),
            (1620, 0x043E, bytes.fromhex("000005de000005e14400000003820291000000000000")),
            (1620, 0x043E, bytes.fromhex("000005de000005e138cc000003830290000000000000")),
        ]
        for tick, instance in zip(range(1628, 1679, 10), (0x19af1, 0x19af2, 0x19af5, 0x19af7, 0x19afa, 0x19afb), strict=True):
            if tick == 1678:
                if defenders:
                    events.append((tick, 0x042B, bytes.fromhex("000005de01010f00000000000000")))
                events.append((tick, 0x042B, bytes.fromhex("000005de02010000000000000000")))
            events.append((tick, 0x043E, struct.pack(">IIHIH6x", 1505, 1505, 0x4066, instance, 61)))
            events.append((tick, 0x041D, bytes.fromhex("000005e140a56000050001000000")))
            if tick != 1678 or defenders:
                events.append((tick, 0x041E, bytes.fromhex("000005de000005e1c1cfa95b00100100000000000000")))
        rows[8:-2] = events
    return viewer, streams


class SeatOutcomes(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def test_living_frostguard_requires_mark_pulse_train_and_public_gain(self):
        verify(write(self.root, *frost_hit()))
        for tick, op, offset, byte in (
                (1620, 0x041E, 13, 10), (1620, 0x043E, 15, 0), (1620, 0x043E, 8, 0),
                (1648, 0x041D, 8, 0), (1678, 0x043E, 15, 66), (1678, 0x041D, 8, 3),
                (1678, 0x041D, 13, 1), (1678, 0x041E, 15, 1)):
            viewer, streams = frost_hit()
            for rows in streams.values():
                for i, (when, opcode, body) in enumerate(rows):
                    if (when, opcode) == (tick, op):
                        rows[i] = (when, opcode, changed(body, offset, byte))
                        break
            with self.subTest(tick=tick, op=op, offset=offset), self.assertRaisesRegex(ValueError, "private 041E"):
                verify(write(self.root, viewer, streams))
        viewer, streams = frost_hit()
        del streams[1505][-3]
        with self.assertRaises(ValueError):
            verify(write(self.root, viewer, streams))

    def test_storm_travel_preserves_the_original_flash_hit_and_public_debit(self):
        rows = [(223.8018, op, bytes.fromhex(hex_body)) for op, hex_body in STORM_ORIGINAL]
        events = TeamEvents()
        events.link(rows, 3, 1504, 1503)
        self.assertEqual(events.strike_hits, {(rows[0][0], rows[-1][2], 987, rows[1][2])})
        flash, loss, *contact = STORM_IMPACT
        verify(write(self.root, *storm_hit(caster=[STORM_HIDE], defenders=[flash, *contact])))
        for bits in ("bf000000", "beaaaaab", "be2aaaab"):
            with self.subTest(bits=bits):
                debit = (*loss[:2], loss[2].replace("bf000000", bits))
                verify(write(self.root, *storm_hit(caster=[STORM_HIDE, debit], defenders=[flash, debit, *contact])))

    def test_private_storm_rejects_a_displaced_or_unrelated_attribute(self):
        flash, loss, *contact = STORM_IMPACT
        tick, op, body = loss
        for invalid in (
                (tick, 0x041D, body), (tick, op, body[:-2]), (tick, op, body + "00"),
                *((tick, op, changed(bytes.fromhex(body), offset, val).hex())
                  for offset, val in ((3, 222), (7, 0), (8, 63), (8, 192), (12, 17), (13, 2), (14, 1), (21, 1))),
                *((tick, op, body.replace("bf000000", bits)) for bits in ("00000000", "ffc00000", "ff800000"))):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                verify(write(self.root, *storm_hit(caster=[STORM_HIDE, invalid], defenders=[flash, invalid, *contact])))

    def test_storm_proof_requires_the_same_warning_declaration_and_public_loss(self):
        warning, spawn, aura = STORM_LAUNCH
        flash, loss, first, second, hit = STORM_IMPACT
        for missing in (
                dict(launch=[spawn, aura]), dict(launch=[warning, spawn]),
                dict(launch=[warning, (7634, *spawn[1:]), (7634, *aura[1:])]),
                dict(launch=[(*warning[:2], warning[2].replace("05dd", "05dc")), spawn, aura]),
                dict(caster=[STORM_HIDE]), dict(caster=[STORM_HIDE, loss, loss]),
                dict(caster=[STORM_HIDE, (7650, *loss[1:])]),
                dict(defenders=[(7650, *flash[1:]), (7650, *loss[1:]), first, second, hit]),
                dict(caster=[STORM_HIDE, (*loss[:2], loss[2].replace("bf000000", "beaaaaab"))]),
                dict(defenders=[loss, first, second, hit]), dict(defenders=[flash, loss, second, hit]),
                dict(defenders=[flash, loss, loss, first, second, hit]),
                dict(defenders=[flash, loss, first, loss, second, hit]),
                dict(defenders=[flash, loss, first, second, (7652, *hit[1:])])):
            with self.subTest(missing=missing), self.assertRaises(ValueError):
                verify(write(self.root, *storm_hit(**missing)))
        viewer, streams = storm_hit()
        streams[1504].remove((loss[0], loss[1], bytes.fromhex(loss[2])))
        with self.assertRaisesRegex(ValueError, "deliveries disagree"):
            verify(write(self.root, viewer, streams))

    def test_chain_lightning_reaches_a_hero_hidden_in_brush(self):
        # 192.50 has no Travel balance left to remove.
        for evidence in ({}, dict(caster=[CHAIN_HIDE], defenders=[CHAIN_BOUNCE, CHAIN_IMPACT])):
            with self.subTest(evidence=evidence):
                self.assertEqual(verify(write(self.root, *chain_hit(**evidence)))[:2], (1, "surrender"))

    def test_chain_lightning_follows_hidden_hops_back_to_the_shared_beam(self):
        # The recorded bounce, repeated through a second hidden hero.
        hide = edited(CHAIN_HIDE, 3, 0xDC)
        first = edited(CHAIN_BOUNCE, 3, 0xDC)
        hit = edited(CHAIN_IMPACT, 3, 0xDC)
        second = edited(CHAIN_BOUNCE, 29, 0xDC)
        caster = [hide, CHAIN_HIDE]
        verify(write(self.root, *chain_hit("43316b10", caster=caster,
                                           defenders=[first, hit, second, CHAIN_IMPACT])))
        for origin in (0xDF, 0xE1):
            broken = [edited(first, 29, origin), hit, second, CHAIN_IMPACT]
            with self.subTest(origin=origin), self.assertRaisesRegex(ValueError, "private 041E"):
                verify(write(self.root, *chain_hit("43316b10", caster=caster, defenders=broken)))

    def test_chain_lightning_requires_the_shared_beam_reveal_and_public_loss(self):
        bounce, loss, impact = CHAIN_BOUNCE, CHAIN_LOSS, CHAIN_IMPACT
        late = (3823, *CHAIN_FIRST[1:])
        invalid = [
            dict(shared=[CHAIN_REVEAL]), dict(shared=[CHAIN_FIRST]), dict(shared=[CHAIN_REVEAL, late]),
            # Reveal 66 and the reveal of another hero.
            dict(shared=[edited(CHAIN_REVEAL, 15, 66), CHAIN_FIRST]),
            dict(shared=[edited(edited(CHAIN_REVEAL, 3, 0xE1), 7, 0xE1), CHAIN_FIRST]),
            # The first beam reached the defenders only, or hit the same hero.
            dict(shared=[CHAIN_REVEAL], defenders=[CHAIN_FIRST, bounce, loss, impact]),
            dict(shared=[CHAIN_REVEAL, edited(CHAIN_FIRST, 3, 0xDF)]),
            dict(caster=[CHAIN_HIDE]), dict(caster=[CHAIN_HIDE, loss, loss]),
            dict(caster=[CHAIN_HIDE, edited(loss, 3, 0xDD)]),
            dict(defenders=[loss, impact]), dict(defenders=[impact, bounce, loss]),
            dict(defenders=[bounce, loss, loss, impact]), dict(defenders=[bounce, loss, (3823, *impact[1:])]),
            dict(defenders=[bounce, loss, edited(impact, 13, 1)]), dict(defenders=[bounce, loss, edited(impact, 15, 1)]),
        ]
        # duration, definition, stacks, unused words, origin, flag and padding
        for offset, value in ((9, 0), (15, 0), (17, 2), (21, 1), (25, 1), (29, 0xDF), (33, 0), (37, 1)):
            invalid.append(dict(shared=[CHAIN_REVEAL, edited(CHAIN_FIRST, offset, value)]))
        for offset, value in ((9, 0), (15, 0xC5), (17, 2), (21, 1), (25, 1), (29, 0xE1), (29, 0xDF), (33, 1), (37, 1)):
            invalid.append(dict(defenders=[edited(bounce, offset, value), loss, impact]))
        no_instance = (*bounce[:2], bounce[2].replace("000085c9", "00000000"))
        invalid += [dict(defenders=[no_instance, loss, impact]),
                    dict(defenders=[(*bounce[:2], bounce[2][:-2]), loss, impact])]
        for evidence in invalid:
            with self.subTest(evidence=evidence), self.assertRaisesRegex(ValueError, "private 041E"):
                verify(write(self.root, *chain_hit(**evidence)))

    def test_only_independent_delivery_evidence_fills_the_two_private_events(self):
        for camera, reason in ((False, "1505 hero"), (True, "1504 camera count")):
            with self.subTest(camera=camera), TemporaryDirectory() as temp:
                viewer, streams = fragments(camera)
                path = write(Path(temp), viewer, streams)
                result = verify(path)
                self.assertEqual(result[4:6], (len(streams[viewer]) - 1, len(streams[viewer])))
                with self.assertRaisesRegex(ValueError, reason):
                    verify_match_outcome.verify(replay(path))
                # Old suites have a strict single-view check.
                (path.parent / "outcome-seats").rename(path.parent / "other")
                with self.assertRaisesRegex(ValueError, reason):
                    verify(path)

    def test_reject_missing_stream_checksum_wrong_recipient_and_inconsistent_peers(self):
        viewer, streams = fragments(False)
        path = write(self.root, viewer, streams)
        ally = self.root / "outcome-seats" / "1503.vgr"
        ally.unlink()
        with self.assertRaisesRegex(ValueError, "index"):
            verify(path)
        write(self.root, viewer, streams)
        ally.write_bytes(ally.read_bytes()[:-1])
        with self.assertRaisesRegex(ValueError, "checksum"):
            verify(path)
        for actor, replacement, reason in (
            (1504, (0, streams[1502][0]), "recipient"),
            (1504, (-3, (9055, 0x041E, SECOND)), "deliveries disagree"),
            (1503, (-2, (9100, 0x048D, changed(streams[1503][-2][2], 116, 0))), "disagree"),
            (1500, (-4, (9047, 0x041E, FIRST[:-1])), "record"),
            (1502, (-1, (9099, 0x03F1, bytes.fromhex("000000010200"))), "record"),
        ):
            with self.subTest(actor=actor, reason=reason):
                viewer, streams = fragments(False)
                i, row = replacement
                streams[actor][i] = row
                with self.assertRaisesRegex(ValueError, reason):
                    verify(write(self.root, viewer, streams))

    def test_posthumous_041e_needs_a_target_still_hidden_from_that_team(self):
        for incorrect in ("visible", "sight regained", "alive", "respawn", "wrong source", "inflated"):
            with self.subTest(incorrect=incorrect):
                viewer, streams = fragments(False)
                for actor, rows in streams.items():
                    if incorrect == "visible" and actor % 2:
                        rows[-4] = 9044, 0x042B, changed(HIDE, 6, 1)
                    if incorrect == "sight regained" and actor % 2:
                        rows.insert(-2, (9050, 0x042B, changed(HIDE, 6, 1)))
                    if incorrect == "alive":
                        rows.remove((9046, 0x0430, DEATH))
                    if incorrect == "respawn":
                        rows.insert(-2, (9050, 0x0432, struct.pack(">I18x", 1505)))
                        rows.sort(key=lambda row: row[0])
                    if incorrect == "wrong source" and not actor % 2:
                        rows[-4] = 9047, 0x041E, changed(FIRST, 7, 0xdf)
                    if incorrect == "inflated":
                        rows[-2] = 9100, 0x048D, changed(rows[-2][2], 116, 0x44)
                with self.assertRaisesRegex(ValueError, "041E"):
                    verify(write(self.root, viewer, streams))

    def test_living_caster_requires_a_shared_contact_and_the_exact_reveal_tick(self):
        # A later 8033dd36 run. Caine loses sight at 672. The last
        # private pulse at 678 has the same source as the public 668 hit.
        prior = bytes.fromhex("000005dc000005e1c1cb8b4800100100000000000000")
        hidden = bytes.fromhex("000005dc02010000000000000000")
        reveal = bytes.fromhex("000005e1000005e140660001979f003d000000000000")
        pulse = bytes.fromhex("000005dc000005e1c1a2d5d300100100000000000000")
        for change in (None, "time", "missing", "instance", "actor", "type", "word", "target"):
            with self.subTest(change=change):
                viewer, streams = fragments(False)
                for actor, rows in streams.items():
                    report = bytearray(rows[-2][2])
                    report[116:120] = report[244:248] = bytes.fromhex("4237308e")
                    rows[-2] = 9100, 0x048D, bytes(report)
                    del rows[8:-2]
                    hit = changed(prior, 13, 5) if change == "word" else prior
                    if change == "target":
                        hit = changed(prior, 3, 0xde)
                    rows.insert(-2, (668, 0x041E, hit))
                    if actor % 2:
                        rows.insert(-2, (672, 0x042B, hidden))
                    sight = reveal
                    if change == "instance" and actor == 1502:
                        sight = changed(reveal, 13, 1)
                    if change == "actor":
                        sight = changed(changed(reveal, 3, 0xdf), 7, 0xdf)
                    if change == "type":
                        sight = changed(reveal, 15, 62)
                    if change != "missing" or actor != 1503:
                        rows.insert(-2, (677 if change == "time" else 678, 0x043E, sight))
                    if not actor % 2:
                        rows.insert(-2, (678, 0x041E, pulse))
                path = write(self.root, viewer, streams)
                if change is None:
                    self.assertEqual(verify(path)[:2], (1, "surrender"))
                else:
                    with self.assertRaisesRegex(ValueError, "041E"):
                        verify(path)

    def test_same_team_agreement_alone_cannot_create_a_camera_use(self):
        for body, offset, value in (
            (GRANT, 7, 6), (USE, 7, 0xd3), (USE, 8, 0), (USE, 20, 2),
            (CAMERA, 3, 0x89), (CAMERA, 115, 0xde), (CAMERA, 121, 1), (CAMERA, 12, 0),
            (AURA, 3, 0xfa), (AURA, 7, 0xdf), (AURA, 15, 0x18), (AURA, 8, 0),
            (NEUTRAL, 4, 1), (ENEMY, 6, 1), (FRIENDLY, 6, 0), (USE, None, None),
        ):
            with self.subTest(body=body[:8], offset=offset):
                viewer, streams = fragments(True)
                for rows in streams.values():
                    for i, (tick, op, b) in enumerate(rows):
                        if b == body:
                            if offset is None:
                                rows.insert(i, (tick, op, b))
                            else:
                                rows[i] = tick, op, changed(b, offset, value)
                            break
                with self.assertRaisesRegex(ValueError, "044C|camera"):
                    verify(write(self.root, viewer, streams))

    def test_brush_entry_requires_the_same_reciprocal_reveals_in_both_teams(self):
        # b98d3255, tick 1738. Glaive punts Ringo into the brush.
        shared = [
            (1736, 0x041E, "000005e1000005e0c333c4c8000f0001000000000000"),
            (1738, 0x043E, "000005e0000005e0406600019a67003d000000000000"),
            (1738, 0x043E, "000005e0000005e13e00000075f0003e000000000000"),
            (1738, 0x043E, "000005e1000005e03e00000075f1003e000000000000"),
        ]
        hidden = [(1738, 0x042B, "000005e101030000000000000000")]
        hit = [(1738, 0x041E, "000005e1000005e0c2efb10b000f0000000000000000")]
        for drop in (None, 1, 2, 3):
            rows = [r for i, r in enumerate(shared) if i != drop]
            viewer, streams = private_hit(1504, "4395cea7", 0, rows, hidden, hit)
            path = write(self.root, viewer, streams)
            if drop is None:
                self.assertEqual(verify(path)[:2], (1, "surrender"))
            else:
                with self.assertRaisesRegex(ValueError, "041E"):
                    verify(path)

    def test_hidden_inara_mark_needs_a_shared_point_cast_and_another_marked_hit(self):
        shared = [
            (1092, 0x0416, "000005dfc0eec2c20000000040ab2c5d010000000000"),
            (1092, 0x043E, "000005df000005df40660001991e003d000000000000"),
            (1092, 0x041E, "000005e0000005dfc32e02e8000a0100000000000000"),
            (1092, 0x043E, "000005e0000005df420000400535048a000000000000"),
        ]
        hidden = [(1092, 0x042B, "000005de02030000000000000000")]
        hits = [
            (1092, 0x041E, "000005de000005dfc32e02e8000a0100000000000000"),
            (1092, 0x043E, "000005de000005df420000400335048a000000000000"),
        ]
        for drop in (None, 0, 1, 3, 5):
            rows = [r for i, r in enumerate(shared) if i != drop]
            viewer, streams = private_hit(1503, "43ae02e8", 1, rows, hidden, hits[:1] if drop == 5 else hits)
            path = write(self.root, viewer, streams)
            if drop is None:
                self.assertEqual(verify(path)[:2], (1, "surrender"))
            else:
                with self.assertRaisesRegex(ValueError, "041E"):
                    verify(path)

    def test_hidden_hellfire_pulses_require_a_shared_carrier_and_exact_interval(self):
        shared = [
            (4515, 0x041E, "000005e0000005e1c37a0000000a0100000000000000"),
            (4515, 0x043E, "000005e0000005e144000040055a017e000000000000"),
        ]
        pulse = "000005e0000005e1c25c000000100100000000000000"
        hidden = [(4545, 0x042B, "000005e002010000000000000000")]
        for change in (None, "mark", "late", "early", "beyond"):
            first = shared[:1] if change == "mark" else shared
            tick = {"late": 4576, "early": 4574, "beyond": 4615}.get(change, 4575)
            hits = [(at, 0x041E, pulse) for at in (4555, tick, 4595)]
            viewer, streams = private_hit(1505, "43eb0000", 1, [*first, (4535, 0x041E, pulse)], hidden, hits)
            path = write(self.root, viewer, streams)
            if change is None:
                self.assertEqual(verify(path)[:2], (1, "surrender"))
            else:
                with self.assertRaisesRegex(ValueError, "041E"):
                    verify(path)

    def test_fish_food_can_hit_two_hidden_heroes_after_each_leaves_and_returns(self):
        shared = [
            *FISH_LAUNCH, *FISH_SHARED,
            (8397, 0x043E, "000005df000005e03e0000000f72003e000000000000"),
            (8397, 0x043E, "000005e0000005df3e0000000f73003e000000000000"),
            (8397, 0x041E, "000005e0000005dfc2065ea101ca0100000000000000"),
        ]
        caster = [
            *FISH_CASTER,
            (8405, 0x042B, "000005e001010700000000000000"),
            (8421, 0x042B, "000005e001010000000000000000"),
        ]
        defenders = [
            *FISH_DEFENDERS,
            (8421, 0x042B, "000005e002010f00000000000000"),
            (8425, 0x043E, "000005df000005de3e0000000f76003e000000000000"),
            (8425, 0x043E, "000005de000005df3e0000000f77003e000000000000"),
            (8425, 0x041E, "000005de000005dfc1a9ffac01ca0100000000000000"),
            (8429, 0x043E, "000005df000005e03e0000000f78003e000000000000"),
            (8429, 0x043E, "000005e0000005df3e0000000f79003e000000000000"),
            (8429, 0x041E, "000005e0000005dfc2065ea101ca0100000000000000"),
            (8433, 0x043E, "000005df000005e03e0000000f7a003e000000000000"),
            (8433, 0x043E, "000005e0000005df3e0000000f7b003e000000000000"),
            (8433, 0x041E, "000005e0000005dfc2065ea101ca0100000000000000"),
            (8437, 0x043E, "000005df000005e03e0000000f7c003e000000000000"),
            (8437, 0x043E, "000005e0000005df3e0000000f7d003e000000000000"),
            (8437, 0x041E, "000005e0000005dfc2065ea101ca0100000000000000"),
        ]
        _, streams = private_hit(1503, "43461e82", 1, shared, caster, defenders, ff8a=True)
        for viewer in (1500, 1502):
            with self.subTest(viewer=viewer), TemporaryDirectory() as temp:
                self.assertEqual(verify(write(Path(temp), viewer, streams))[:2], (1, "surrender"))

    def test_fish_food_requires_the_same_complete_launch_and_activation_in_six_seats(self):
        for i in range(len(FISH_LAUNCH)):
            with self.subTest(missing=i), self.assertRaisesRegex(ValueError, "private 041E"):
                verify(write(self.root, *fish_hit(launch=FISH_LAUNCH[:i] + FISH_LAUNCH[i + 1:])))
        for i, offset, value in (
            (0, 3, 0xde), (0, 16, 1), (0, 21, 1), (1, 3, 0xde), (1, 13, 1),
            (2, 15, 66), (3, 3, 0x9b), (3, 4, 0), (3, 12, 1), (3, 20, 1),
            (3, 115, 0xde), (3, 116, 1), (3, 121, 2), (4, 7, 0xb0),
            (5, 3, 0xb0), (5, 8, 1), (5, 13, 0x3e), (5, 15, 0xb6), (6, 3, 0xb0), (6, 7, 0xde),
            (6, 8, 0x47), (6, 13, 0x3d), (6, 15, 0xb5), (6, 21, 1),
        ):
            launch = FISH_LAUNCH.copy()
            tick, op, b = launch[i]
            launch[i] = tick, op, changed(bytes.fromhex(b), offset, value).hex()
            with self.subTest(i=i, offset=offset), self.assertRaisesRegex(ValueError, "private 041E"):
                verify(write(self.root, *fish_hit(launch=launch)))
        for seat in HEROES:
            viewer, streams = fish_hit()
            i = next(i for i, row in enumerate(streams[seat]) if row[0] == 8293)
            tick, op, b = streams[seat][i]
            streams[seat][i] = tick, op, changed(b, 13, 0x46)
            with self.subTest(seat=seat), self.assertRaisesRegex(ValueError, "private 041E"):
                verify(write(self.root, viewer, streams))

    def test_fish_food_requires_a_matching_public_contact_and_both_private_reveals(self):
        for i in range(len(FISH_SHARED)):
            with self.subTest(public=i), self.assertRaisesRegex(ValueError, "private 041E"):
                verify(write(self.root, *fish_hit(shared=FISH_SHARED[:i] + FISH_SHARED[i + 1:])))
        for i in range(len(FISH_DEFENDERS) - 1):
            with self.subTest(private=i), self.assertRaisesRegex(ValueError, "private 041E"):
                verify(write(self.root, *fish_hit(defenders=FISH_DEFENDERS[:i] + FISH_DEFENDERS[i + 1:])))
        for group, i, offset, value in (
            ("shared", 1, 13, 0x70), ("shared", 2, 3, 0xe0), ("shared", 2, 11, 0xad),
            ("shared", 2, 14, 0), ("shared", 2, 15, 1), ("caster", 1, 6, 1),
            ("defenders", 0, 6, 0), ("defenders", 1, 6, 0), ("defenders", 2, 8, 0x40),
            ("defenders", 3, 13, 0x74), ("defenders", 4, 14, 0), ("defenders", 4, 15, 1),
        ):
            rows = dict(shared=FISH_SHARED, caster=FISH_CASTER, defenders=FISH_DEFENDERS)[group].copy()
            tick, op, b = rows[i]
            rows[i] = tick, op, changed(bytes.fromhex(b), offset, value).hex()
            with self.subTest(group=group, i=i, offset=offset), self.assertRaisesRegex(ValueError, "private 041E"):
                verify(write(self.root, *fish_hit(**{group: rows})))
        for extra in (
            [*FISH_DEFENDERS[:-1], (8421, *FISH_DEFENDERS[0][1:]), FISH_DEFENDERS[-1]],
            [*FISH_DEFENDERS, FISH_DEFENDERS[-1]],
            [*FISH_DEFENDERS[:2], *((8421, op, b) for _, op, b in FISH_SHARED)],
        ):
            with self.assertRaisesRegex(ValueError, "private 041E"):
                verify(write(self.root, *fish_hit(defenders=extra)))
        with self.assertRaisesRegex(ValueError, "private 041E"):
            verify(write(self.root, *fish_hit(caster=[*FISH_CASTER, *FISH_DEFENDERS[2:4]])))

    def test_fish_food_cannot_borrow_a_hit_across_phase_death_or_replacement(self):
        for tick in (8420, 8422, 8453, 8457):
            rows = [(tick if t == 8421 else t, op, b) for t, op, b in FISH_DEFENDERS]
            with self.subTest(tick=tick), self.assertRaisesRegex(ValueError, "private 041E"):
                verify(write(self.root, *fish_hit(defenders=rows)))
        for tick in (8293, 8392):
            rows = [(tick, op, b) for _, op, b in FISH_SHARED]
            with self.subTest(prior=tick), self.assertRaisesRegex(ValueError, "private 041E"):
                verify(write(self.root, *fish_hit(shared=rows)))
        active = FISH_LAUNCH[-1]
        for tick in (8292, 8294):
            launch = [*FISH_LAUNCH[:-1], (tick, *active[1:])]
            with self.subTest(activation=tick), self.assertRaisesRegex(ValueError, "private 041E"):
                verify(write(self.root, *fish_hit(launch=launch)))
        destroy = (8394, 0x040B, "00009caf0000")
        replacement = [
            (t + 120, op, b.replace("00009caf", "00009cb0").replace("05dfdf01", "05dfe001"))
            for t, op, b in FISH_LAUNCH
        ]
        for extra in (
            [destroy], [(8421, *destroy[1:])], [destroy, *replacement], replacement,
            [(8394, 0x0430, "00009cafffffffff000000000000")], [(8394, 0x0431, "00009caf0000")],
            [(8394, 0x043E, "00009caf000005df34cc0000980d0026000000000000")],
            [(8394, 0x03F2, changed(CAMERA, 116, 0xdf).hex())],
            [(8281, 0x0445, "00009caf0000973d000000000000")],
            [(8394, 0x0446, "00009caf00009745000000000000")],
            [(8394, 0x0441, "00009caf00009745000000000000")],
            [(8394, 0x0430, "000005de000005df000000000000")],
            [(8394, 0x0430, "000005df000005de000000000000")],
        ):
            with self.subTest(extra=extra[0]), self.assertRaisesRegex(ValueError, "private 041E"):
                verify(write(self.root, *fish_hit(launch=[*FISH_LAUNCH, *extra])))
        # The new pool arms at 8413. A public hit on its own phase at
        # 8417 can support another pulse at 8421, even with the old 040B.
        shared = [
            *FISH_LAUNCH, *FISH_SHARED, destroy, *replacement,
            (8417, 0x043E, "000005df000005de3e0000000f72003e000000000000"),
            (8417, 0x043E, "000005de000005df3e0000000f73003e000000000000"),
            (8417, *FISH_SHARED[-1][1:]),
        ]
        caster = [(8416, *FISH_CASTER[0][1:]), (8420, *FISH_CASTER[1][1:])]
        fixture = private_hit(1503, "427eff82", 1, shared, caster, FISH_DEFENDERS, ff8a=True)
        self.assertEqual(verify(write(self.root, *fixture))[:2], (1, "surrender"))

    def test_storm_requires_shared_warning_child_and_defenders_exact_hit_marker(self):
        # ff8a37e1. Varya's second bolt is due 16 ticks after its child.
        shared = [
            (9316, 0x043E, "000005dd000005e046330000999903d6000000000000"),
            (9399, 0x03F2,
             "0000019f8e2c73de00009cbfc28eb4123d192e1f40a45c96bf20383100000000"
             "bf47a9fc00000000000000000000000000000000000000000000000000000000"
             "0000000000000000000000000000000000000000000000000101010101010101"
             "00000100000000000000000000000000000005e0f5010001ff0200000000"),
            (9399, 0x043E, "00009cbf000005e0bc00000099ca03d8000000000000"),
        ]
        hidden = [(9215, 0x042B, "000005dd02010000000000000000")]
        hits = [
            (9415, 0x043E, "000005dd000005e04000000099cf03dc000000000000"),
            (9415, 0x043E, "000005e0000005dd3e00000099d1003e000000000000"),
            (9415, 0x043E, "000005dd000005e03e00000099d2003e000000000000"),
            (9415, 0x041E, "000005dd000005e0c3b9950d000a0100000000000000"),
        ]
        for drop in (None, 0, 1, 2, 3, 4, 5, "late"):
            rows = [r for i, r in enumerate(shared) if i != drop]
            seen = [(t + (drop == "late"), op, b) for i, (t, op, b) in enumerate(hits, 3) if i != drop]
            viewer, streams = private_hit(1504, "43b9950d", 1, rows, hidden, seen, ff8a=True)
            path = write(self.root, viewer, streams)
            if drop is None:
                self.assertEqual(verify(path)[:2], (1, "surrender"))
            else:
                with self.assertRaisesRegex(ValueError, "041E"):
                    verify(path)
