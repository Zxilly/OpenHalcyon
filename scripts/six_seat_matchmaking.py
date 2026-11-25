"""Join six independent OpenHalcyon test guests through a loopback platform."""
import argparse
import ipaddress
import json
from pathlib import Path
import ssl
import time
from urllib.error import HTTPError
from urllib.parse import urlsplit
from urllib.request import HTTPRedirectHandler, HTTPSHandler, ProxyHandler, Request, build_opener
from uuid import UUID, uuid4


MODE = "blitz_pvp_pure"
SEATS = 6


def loopback_authority(value):
    address = urlsplit("//" + value)
    if (not address.hostname or not ipaddress.ip_address(address.hostname).is_loopback
            or not address.port or address.username or address.password
            or address.path or address.query or address.fragment):
        raise ValueError("an explicit loopback IP and port are required")
    return value


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


class Platform:
    def __init__(self, origin, certificate):
        address = urlsplit(origin)
        if address.scheme != "https" or address.path or address.query or address.fragment:
            raise ValueError("the platform origin must be a loopback HTTPS origin")
        loopback_authority(address.netloc)
        context = ssl.create_default_context(cafile=certificate)
        self.origin = origin
        self.http = build_opener(ProxyHandler({}), HTTPSHandler(context=context), NoRedirect())

    def request(self, method, path, *, token=None, body=None):
        headers = {"Accept": "application/json"}
        if token:
            headers["Authorization"] = "Bearer " + token
        payload = None
        if body is not None:
            headers["Content-Type"] = "application/json"
            payload = json.dumps(body).encode()
        try:
            with self.http.open(Request(self.origin + path, payload, headers, method=method),
                                timeout=4) as response:
                if response.status == 204:
                    return None
                raw = response.read(65537)
                if len(raw) > 65536:
                    raise RuntimeError("platform response exceeds limit")
                return json.loads(raw)
        except HTTPError as error:
            raise RuntimeError(f"{method} {path} returned HTTP {error.code}") from None


def observe(platform, sessions, phase, deadline, match_id=None):
    while time.monotonic() < deadline:
        lobbies = []
        for player, token in sessions:
            profile = platform.request("GET", "/api/v1/me", token=token)
            if str(UUID(profile["playerId"])) != player:
                raise RuntimeError("profile identity does not match its session")
            lobby = profile["lobby"]
            if lobby and lobby.get("mode") != MODE:
                raise RuntimeError("test guest entered a different queue")
            if lobby and match_id and lobby.get("matchId") != match_id:
                raise RuntimeError("test guest no longer holds the expected offer")
            if lobby and lobby.get("phase") == phase:
                lobbies.append(lobby)
        if len(lobbies) == SEATS:
            ids = {str(UUID(lobby["matchId"])) for lobby in lobbies}
            if len(ids) != 1:
                raise RuntimeError("all six guests must have the same offer")
            return ids.pop(), lobbies
        time.sleep(0.1)
    raise RuntimeError(f"timed out waiting for all six test guests in {phase}")


def match(platform):
    sessions = []
    prefix = uuid4().hex[:12]
    for seat in range(SEATS):
        guest = platform.request("POST", "/api/v1/guests", body={"name": f"QA{prefix}-{seat}"})
        sessions.append((str(UUID(guest["playerId"])), guest["sessionToken"]))
    if len({player for player, _ in sessions}) != SEATS:
        raise RuntimeError("platform did not create six distinct identities")
    queued = []
    try:
        for _, token in sessions:
            platform.request("POST", "/api/v1/queue", token=token, body={"mode": MODE})
            queued.append(token)
        match_id, _ = observe(platform, sessions, "offered", time.monotonic() + 20)
        for token in queued:
            platform.request("POST", f"/api/v1/matches/{match_id}/accept", token=token)
        _, played = observe(platform, sessions, "playing", time.monotonic() + 20, match_id)
        addresses = {loopback_authority(lobby["address"]) for lobby in played}
        if len(addresses) != 1:
            raise RuntimeError("the six seats did not receive the same game endpoint")
        return dict(version=1, mode=MODE, match_id=match_id, address=addresses.pop(),
                    seats=[dict(player_id=player) for player, _ in sessions])
    except BaseException:
        for token in queued:
            try:
                platform.request("DELETE", "/api/v1/queue", token=token)
            except (RuntimeError, OSError):
                pass
        raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--origin", required=True)
    parser.add_argument("--ca", type=Path, help="trusted certificate for this test platform")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    platform = Platform(args.origin, args.ca)
    # Reserve the output first so an existing handoff cannot be overwritten.
    with args.output.open("x", encoding="utf-8") as handle:
        try:
            descriptor = match(platform)
        except BaseException:
            handle.close()
            args.output.unlink()
            raise
        json.dump(descriptor, handle, indent=2)
        handle.write("\n")


if __name__ == "__main__":
    main()
