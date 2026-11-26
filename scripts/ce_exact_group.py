"""Run one bounded stock CE ARAL party attempt with six new independent guests."""
import argparse
from base64 import b64decode, b64encode
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import socket
from statistics import fmean, pstdev
import subprocess
from secrets import randbelow
from time import monotonic, sleep
from uuid import UUID

from ce_guest_bootstrap import create_session, open_bootstrap, rpc_once, secure_origin

MODES = ("blitz_pvp_pure", "casual_aral")
OFFER_STATES = {"matched_partners", "match_pending"}


def protect_session(data, decrypt=False):
    if os.name != "nt":
        raise ValueError("persistent stock test sessions require Windows DPAPI")
    operation = "Unprotect" if decrypt else "Protect"
    command = ("Add-Type -AssemblyName System.Security; "
               "$bytes=[Convert]::FromBase64String([Console]::In.ReadToEnd()); "
               f"$result=[Security.Cryptography.ProtectedData]::{operation}("
               "$bytes,$null,[Security.Cryptography.DataProtectionScope]::CurrentUser); "
               "[Console]::Write([Convert]::ToBase64String($result))")
    result = subprocess.run(
        ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", command],
        input=b64encode(data), stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
        check=False, timeout=10,
    )
    if result.returncode != 0:
        raise ValueError("Windows DPAPI could not read or protect the test sessions")
    return b64decode(result.stdout, validate=True)


def save_sessions(destination, seats):
    data = json.dumps([{
        "origin": seat.origin, "token": seat.token, "player": seat.player, "handle": seat.handle, "sites": seat.sites,
    } for seat in seats]).encode()
    temporary = destination.with_suffix(destination.suffix + ".new")
    with temporary.open("xb") as stream:
        stream.write(protect_session(data))
        stream.flush()
        os.fsync(stream.fileno())
    temporary.replace(destination)


class Seat:
    def __init__(self, http, origin, receipt, handle):
        self.http, self.bootstrap, self.receipt = http, origin, receipt
        self.handle = handle
        self.join_attempted = False

    def connect(self):
        session = create_session(self.http, self.bootstrap, self.receipt, True)
        if not session:
            return False
        self.origin, self.token, self.player, self.sites = session
        self.player = normalized_uuid(self.player)
        if self.player is None:
            return False
        rename = self.call("renamePlayerHandle", "", self.handle)
        self.receipt["handle_confirmed"] = (isinstance(rename, dict)
                                            and rename.get("success") is True
                                            and rename.get("handle") == self.handle)
        return self.receipt["handle_confirmed"]

    def accept(self, match_id):
        response = self.call("acceptMatch", match_id)
        self.receipt["accept_return_type"] = type(response).__name__
        self.receipt["accept_return_true"] = response is True
        return self.receipt.get("acceptMatch_code") == 0 and response is not False

    def call(self, method, *args):
        result = rpc_once(self.http, self.origin, method, [self.token, *args], self.receipt, method)
        self.token = result.get("sessionToken") or self.token
        return result.get("returnValue")

    def measure_sites(self):
        measurements = []
        outcomes = []
        rows = self.sites if isinstance(self.sites, list) else []
        for row in rows[:4]:
            if not isinstance(row, dict):
                continue
            name, host, port = (row.get(key) for key in ("site", "host", "port"))
            if (not isinstance(name, str) or not name or not isinstance(host, str) or not host
                    or type(port) is not int or not 1 <= port <= 65535):
                continue
            samples, failures = [], 0
            for _ in range(3):
                start = monotonic()
                try:
                    with socket.create_connection((host, port), timeout=2):
                        samples.append((monotonic() - start) * 1000)
                except OSError:
                    failures += 1
            outcomes.append({"connections": len(samples), "failures": failures})
            if samples and not failures:
                measurements.append({"site": name, "host": host, "avg": fmean(samples),
                                     "stdDev": pstdev(samples), "max": max(samples),
                                     "current": samples[-1]})
        self.receipt["site_probe"] = {"method": "tcp-connect", "outcomes": outcomes,
                                      "reported": len(measurements)}
        return measurements

    def join(self, mode, code, measurements):
        self.join_attempted = True
        response = self.call("joinLobby", json.dumps({
            "lobby": mode, "elo": code, "playerHandle": self.handle,
            "equippedHat": "", "equippedEmoji": "", "equippedPingPack": "SOCIAL_PINGS_DEFAULT_PACK",
            "sites": measurements,
        }), "147219")
        return isinstance(response, dict) and response.get("success") is True

    def update(self):
        state = self.call("update")
        if not isinstance(state, dict):
            return {}
        phase = state.get("state")
        self.receipt["state"] = phase if phase in OFFER_STATES | {
            "menus", "pending_auto", "playing", "post_match"
        } else "unknown"
        self.receipt["state_match_id_shape"] = value_shape(state.get("matchId"))
        self.receipt["state_assignment_fields"] = [
            name for name in ("host", "port", "site", "matchId", "gameServer", "map")
            if name in state
        ]
        return state

    def offer(self):
        response = self.call("queryPendingMatch")
        if isinstance(response, dict):
            self.receipt["offer_valid"] = response.get("isValid") is True
            self.receipt["offer_match_id_shape"] = value_shape(response.get("matchId"))
            ttl = response.get("ttl")
            self.receipt["offer_ttl"] = ttl if type(ttl) in (int, float) else None
            if isinstance(response.get("responses"), list):
                rows = response["responses"]
                self.receipt["offer_seat_count"] = len(rows)
                self.receipt["offer_rows_with_uuid"] = sum(
                    row_uuid(row) is not None for row in rows
                )
                self.receipt["offer_row_keys"] = sorted({
                    key for row in rows if isinstance(row, dict)
                    for key in ("playerUUID", "playerUuid", "playerId", "response", "acceptDelay", "team", "seat")
                    if key in row
                })
        return response


def value_shape(value):
    if canonical_uuid(value):
        return f"uuid[{len(value)}]"
    if isinstance(value, str):
        return f"string[{len(value)}]"
    return type(value).__name__


def normalized_uuid(value):
    if not isinstance(value, str) or len(value) not in (32, 36):
        return None
    try:
        return str(UUID(value))
    except ValueError:
        return None


def canonical_uuid(value):
    return normalized_uuid(value) is not None


def row_uuid(row):
    if not isinstance(row, dict):
        return None
    keys = ("playerUUID", "playerUuid", "playerId")
    supplied = [normalized_uuid(row[key]) for key in keys if key in row]
    return supplied[0] if supplied and len(set(supplied)) == 1 else None


def exact_roster(offer, players):
    if not isinstance(offer, dict) or not isinstance(offer.get("responses"), list):
        return False
    rows = offer["responses"]
    ids = [row_uuid(row) for row in rows if isinstance(row, dict)]
    return (len(rows) == len(ids) == len(players)
            and all(canonical_uuid(value) for value in ids) and set(ids) == players)


def exact_offer(offers, players):
    if len(offers) != len(players):
        return None
    player_rows = set()
    for offer in offers:
        if not isinstance(offer, dict) or type(offer.get("ttl")) not in (int, float) or offer["ttl"] <= 0:
            return None
        if not canonical_uuid(offer.get("matchId")):
            return None
        rows = offer.get("responses")
        if rows is None:
            continue
        if not isinstance(rows, list):
            return None
        for row in rows:
            player = row_uuid(row)
            if not canonical_uuid(player) or player not in players:
                return None
            player_rows.add(player)
    match_ids = {normalized_uuid(offer["matchId"]) for offer in offers}
    return next(iter(match_ids)) if len(match_ids) == 1 and player_rows == players else None


def acceptance_coverage(offers, match_id, players):
    """Summarize server-observed acceptance for only the verified cohort."""
    counts = []
    for offer in offers:
        if not isinstance(offer, dict) or normalized_uuid(offer.get("matchId")) != match_id:
            counts.append(None)
            continue
        rows = offer.get("responses")
        if not isinstance(rows, list):
            counts.append(None)
            continue
        if any(row_uuid(row) not in players for row in rows):
            counts.append(None)
            continue
        counts.append(sorted({row["response"] for row in rows if type(row.get("response")) is int}))
    return counts


def accepted_seat_counts(offers, match_id, players):
    return [
        len({row_uuid(row) for row in offer["responses"]
             if type(row.get("response")) is int and row["response"] == 1})
        if codes is not None else None
        for offer, codes in zip(offers, acceptance_coverage(offers, match_id, players), strict=True)
    ]


def run(bootstrap, mode, receipt, session_file=None, measure_sites=False, exit_post_match=False):
    http, origin, status = open_bootstrap(bootstrap)
    code = 3001 + randbelow(6999)
    receipt.update(bootstrap_http_status=status, mode=mode, seats=[{} for _ in range(6)])
    suffix = f"{randbelow(1 << 20):05x}"
    seats = [Seat(http, origin, row, f"{code}_qa{suffix}{index}") for index, row in enumerate(receipt["seats"])]
    reuse = session_file is not None and session_file.exists()
    if reuse:
        saved = json.loads(protect_session(session_file.read_bytes(), decrypt=True))
        if not isinstance(saved, list) or len(saved) != len(seats):
            raise ValueError("cached stock test sessions have an invalid roster")
        code = int(saved[0]["handle"].split("_", 1)[0])
        if not 3001 <= code <= 9999:
            raise ValueError("cached stock test session grouping code is invalid")
        for seat, row in zip(seats, saved, strict=True):
            seat.origin = secure_origin(row["origin"])
            seat.token = row["token"]
            seat.player = normalized_uuid(row["player"])
            seat.handle = row["handle"]
            seat.sites = row.get("sites")
            if not seat.player or not seat.handle.startswith(f"{code}_") or not seat.token:
                raise ValueError("cached stock test session identity is invalid")
    receipt["reused_test_sessions"] = reuse
    with ThreadPoolExecutor(max_workers=len(seats)) as pool:
        def batch(fn):
            return list(pool.map(fn, seats))

        try:
            receipt["status"] = "guest-or-name-failed"
            if reuse:
                states = batch(Seat.update)
                phases = [state.get("state") for state in states]
                receipt["cached_initial_states"] = [seat.receipt.get("state") for seat in seats]
                if not all(states):
                    receipt["status"] = "cached-sessions-update-failed"
                    return
                if exit_post_match and all(phase in ("menus", "post_match") for phase in phases):
                    completed = [seat for seat, phase in zip(seats, phases, strict=True)
                                 if phase == "post_match"]
                    if completed:
                        replies = list(pool.map(lambda seat: seat.call("notifyExitPostMatch"), completed))
                        receipt["post_match_exit_success"] = sum(reply is True for reply in replies)
                        states = batch(Seat.update)
                if not all(state.get("state") == "menus" for state in states):
                    receipt["status"] = "cached-sessions-not-idle"
                    return
            elif not all(batch(Seat.connect)):
                return
            if session_file is not None:
                save_sessions(session_file, seats)
            players = {seat.player for seat in seats}
            if len(players) != 6:
                receipt["status"] = "guest-identities-not-distinct"
                return

            receipt["status"] = "queue-rejected"
            measurements = batch(Seat.measure_sites) if measure_sites else [[]] * len(seats)
            replies = pool.map(lambda pair: pair[0].join(mode, code, pair[1]),
                               zip(seats, measurements, strict=True))
            if not all(list(replies)):
                return

            receipt["status"] = "no-exact-six-seat-offer"
            deadline = monotonic() + 65
            while monotonic() < deadline:
                states = batch(Seat.update)
                if any(state.get("state") == "playing" for state in states):
                    receipt["status"] = "unexpected-playing-before-accept"
                    return
                if all(state.get("state") in OFFER_STATES for state in states):
                    offers = batch(Seat.offer)
                    ids = [normalized_uuid(offer.get("matchId")) for offer in offers if isinstance(offer, dict)]
                    receipt["same_offer_uuid"] = (len(ids) == len(seats)
                                                  and all(canonical_uuid(value) for value in ids)
                                                  and len(set(ids)) == 1)
                    receipt["offer_matching_test_rows"] = [
                        sum(row_uuid(row) in players for row in offer["responses"])
                        if isinstance(offer, dict) and isinstance(offer.get("responses"), list) else 0
                        for offer in offers
                    ]
                    receipt["exact_roster_responses"] = sum(exact_roster(offer, players) for offer in offers)
                    match_id = exact_offer(offers, players)
                    if match_id is None:
                        sleep(3)
                        continue
                    receipt.update(status="accept-unconfirmed", match_id=match_id, exact_seats=6)
                    if not seats[0].accept(match_id):
                        return
                    confirmed = batch(Seat.offer)
                    if (exact_offer(confirmed, players) != match_id
                            or not any(offer.get("isValid") is True for offer in confirmed)):
                        return
                    if not all(pool.map(lambda seat: seat.accept(match_id), seats[1:])):
                        return
                    receipt["status"] = "six-accepts-no-confirmed-assignment"
                    receipt["post_accept_offer_states"] = []
                    assignment_start = monotonic()
                    deadline = monotonic() + 110
                    while monotonic() < deadline:
                        states = batch(Seat.update)
                        phases = [seat.receipt.get("state") for seat in seats]
                        history = receipt.setdefault("assignment_state_transitions", [])
                        if not history or history[-1]["states"] != phases:
                            history.append({"seconds": round(110 - (deadline - monotonic()), 2), "states": phases})
                        if any(phase in OFFER_STATES for phase in phases):
                            pending = batch(Seat.offer)
                            snapshot = {
                                "accepted_counts": accepted_seat_counts(pending, match_id, players),
                                "response_codes": acceptance_coverage(pending, match_id, players),
                            }
                            history = receipt["post_accept_offer_states"]
                            if not history or history[-1]["snapshot"] != snapshot:
                                history.append({"seconds": round(monotonic() - assignment_start, 2),
                                                "snapshot": snapshot})
                        if states and all(state.get("state") == "menus" for state in states):
                            return
                        if all(row.get("state") == "playing" and normalized_uuid(row.get("matchId")) == match_id
                               for row in states):
                            address = (states[0].get("host"), states[0].get("port"))
                            if (isinstance(address[0], str) and address[0] and
                                    type(address[1]) is int and 1 <= address[1] <= 65535 and
                                    all((row.get("host"), row.get("port")) == address for row in states)):
                                receipt.update(status="six-seats-playing", match={
                                    "version": 1, "mode": mode, "match_id": match_id,
                                    "address": f"{address[0]}:{address[1]}",
                                    "seats": [{"player_id": seat.player} for seat in seats],
                                })
                            return
                        sleep(3)
                    return
                sleep(8)
        finally:
            if receipt["status"] != "six-seats-playing":
                batch(lambda seat: seat.call("exitLobby") if seat.join_attempted else None)
            if session_file is not None and all(hasattr(seat, "token") for seat in seats):
                save_sessions(session_file, seats)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bootstrap", required=True)
    parser.add_argument("--mode", choices=MODES, default=MODES[0])
    parser.add_argument("--receipt", required=True, type=Path)
    parser.add_argument("--match-output", type=Path,
                        help="write the game client descriptor when all six receive one assignment")
    parser.add_argument("--session-file", type=Path,
                        help="optional Windows DPAPI protected file in a user-private directory")
    parser.add_argument("--measure-sites", action="store_true",
                        help="measure TCP connect latency for sites announced by each stock session")
    parser.add_argument("--exit-post-match", action="store_true",
                        help="allow cached test seats to leave their completed games before queueing")
    parser.add_argument("--require-existing-sessions", action="store_true",
                        help="fail without registering if the DPAPI cohort file is missing")
    args = parser.parse_args()
    if args.require_existing_sessions and (args.session_file is None or not args.session_file.is_file()):
        parser.error("--require-existing-sessions needs an existing --session-file")
    if args.match_output is not None and (args.match_output.exists()
                                          or args.match_output.resolve() == args.receipt.resolve()):
        parser.error("--match-output must be a new path distinct from --receipt")
    receipt = {"version": 1, "status": "bootstrap-failed"}
    with args.receipt.open("x", encoding="utf-8") as output:
        try:
            run(args.bootstrap, args.mode, receipt, args.session_file, args.measure_sites, args.exit_post_match)
        except (ValueError, TypeError, OSError, AttributeError, KeyError, subprocess.SubprocessError) as exc:
            receipt["error_type"] = type(exc).__name__
        json.dump(receipt, output, indent=2)
        output.write("\n")
    if args.match_output is not None and receipt["status"] == "six-seats-playing":
        with args.match_output.open("x", encoding="utf-8") as output:
            json.dump(receipt["match"], output, indent=2)
            output.write("\n")
    raise SystemExit(0 if receipt["status"] == "six-seats-playing" else 1)


if __name__ == "__main__":
    main()
