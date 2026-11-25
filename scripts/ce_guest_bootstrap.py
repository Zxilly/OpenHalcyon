"""Check stock CE bootstrap and optionally attempt one independent desktop guest."""
import argparse
import json
import platform
import ssl
from urllib.error import HTTPError, URLError
from urllib.parse import urlsplit
from urllib.request import HTTPSHandler, Request, build_opener
from uuid import uuid4

from six_seat_matchmaking import NoRedirect


def read_bounded(response):
    content = response.read(65537)
    if len(content) > 65536:
        raise ValueError("response exceeds limit")
    return content


def secure_origin(location):
    endpoint = urlsplit(location)
    if (endpoint.scheme != "https" or not endpoint.hostname or endpoint.username
            or endpoint.password or endpoint.query or endpoint.fragment):
        raise ValueError("the issued session endpoint must be HTTPS without embedded credentials")
    return location.rstrip("/")


def rpc_once(http, origin, method, args, receipt, stage):
    payload = {"method": method, "params": args}
    request = Request(f"{origin}/JSONRpc/{method}", json.dumps(payload).encode(),
                      {"Content-Type": "application/x-www-form-urlencoded"}, method="POST")
    try:
        with http.open(request, timeout=6) as response:
            receipt[f"{stage}_http_status"] = response.status
            result = json.loads(read_bounded(response))
    except HTTPError as error:
        receipt[f"{stage}_http_status"] = error.code
        return {}
    except URLError as error:
        receipt[f"{stage}_transport_error"] = type(error.reason).__name__
        return {}
    code = result.get("code")
    receipt[f"{stage}_code"] = code if type(code) is int else None
    return result if code == 0 else {}


def open_bootstrap(bootstrap):
    source = urlsplit(bootstrap)
    if (source.scheme not in ("http", "https") or not source.hostname
            or source.username or source.password or source.query or source.fragment):
        raise ValueError("expected the stock bootstrap URL without credentials or parameters")
    http = build_opener(HTTPSHandler(context=ssl.create_default_context()), NoRedirect())
    with http.open(bootstrap, timeout=6) as response:
        status = response.status
        address = read_bounded(response).decode("ascii").strip()
    authority = urlsplit("//" + address)
    if (not authority.hostname or not authority.port or authority.username or authority.password
            or authority.path or authority.query or authority.fragment):
        raise ValueError("bootstrap did not return a bare host and port")
    return http, f"https://{address}", status



def create_session(http, platform_origin, receipt, start_session):
    # Retain the observed CE positional envelope. A truthful desktop profile
    # may be rejected. Do not borrow Android hardware identity or app tokens.
    os_name = platform.system()
    model = f"OpenHalcyon QA CLI ({os_name} {platform.machine()})"
    installation = str(uuid4())
    result = rpc_once(http, platform_origin, "createGuestPlayer", [
        "kindred", "en", "US", "production", "en", "BAKLAVA",
        os_name, "", "147219", 1, os_name, model, installation,
    ], receipt, "guest")
    guest = result.get("returnValue") or {}
    receipt.update(issued_session=bool(result.get("sessionToken")),
                   issued_guest_recovery=bool(guest),
                   guest_return_fields=[key for key in ("playerUUID", "startSessionUrl") if key in guest])
    if start_session and guest.get("startSessionUrl") and guest.get("playerUUID"):
        origin = secure_origin(guest["startSessionUrl"])
        control = result.get("sessionToken") or guest["playerUUID"]
        opened = rpc_once(http, origin, "startSessionForPlayer", [
            control, "147219", 1, "US", "production", "en", "BAKLAVA",
            os_name, os_name, model, installation,
        ], receipt, "session")
        lobby = opened.get("returnValue") or {}
        receipt.update(session_token_issued=bool(opened.get("sessionToken")),
                       session_in_menus=lobby.get("state") == "menus")
        if opened.get("sessionToken") and lobby.get("playerUUID") and receipt["session_in_menus"]:
            return (secure_origin(lobby.get("platformUrl") or origin), opened["sessionToken"],
                    lobby["playerUUID"], lobby.get("pingHostPortInfo"))
    return None


def check(bootstrap, create_guest, start_session=False):
    http, origin, status = open_bootstrap(bootstrap)
    receipt = {"bootstrap_http_status": status, "authority_format_valid": True,
               "guest_attempted": create_guest}
    if create_guest:
        create_session(http, origin, receipt, start_session)
    return receipt


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bootstrap", required=True, help="stock, known bootstrap URL")
    parser.add_argument("--create-guest", action="store_true",
                        help="explicitly send one guest registration without persisting credentials")
    parser.add_argument("--start-session", action="store_true",
                        help="continue the same new guest to the normal menu; does not queue")
    arguments = parser.parse_args()
    if arguments.start_session and not arguments.create_guest:
        parser.error("--start-session needs --create-guest")
    try:
        print(json.dumps(check(arguments.bootstrap, arguments.create_guest, arguments.start_session), indent=2))
    except (OSError, ValueError, TypeError) as error:
        # The URI and response are deliberately absent from diagnostic output.
        print(json.dumps({"status": "failed", "error_type": type(error).__name__}))
        raise SystemExit(1) from None


if __name__ == "__main__":
    main()
