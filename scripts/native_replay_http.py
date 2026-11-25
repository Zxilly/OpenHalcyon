"""Loopback-only curl bindings for the optional native replay API."""

import json
from pathlib import Path
import re
import subprocess
from uuid import UUID

PORT = 17851
ARCHIVE = re.compile(r"[0-9a-f]{64}")
BEARER = re.compile(r"[A-Za-z0-9._~-]{24,256}")


class ReplayHttpError(RuntimeError):
    def __init__(self, method, endpoint, status):
        self.status = status
        super().__init__(f"native replay API {method} {endpoint} returned {status}")


class ReplayHttp:
    def __init__(self, token_file, curl="curl.exe"):
        self.token_file = Path(token_file)
        self.curl = curl

    def _request(self, method, path, archive=None, *, binary=False):
        token = self.token_file.read_text(encoding="ascii").strip()
        if not BEARER.fullmatch(token):
            raise ValueError("invalid native replay API bearer")
        args = [self.curl, "--disable", "--silent", "--show-error", "--noproxy", "*",
                "--proto", "=http", "--connect-timeout", "4", "--max-time", "90",
                "--request", method, "--url", f"http://127.0.0.1:{PORT}/v1/{path}",
                "--write-out", "\n%{http_code}", "--config", "-"]
        if archive is not None:
            args.extend(["--header", "Content-Type: application/zip",
                         "--data-binary", f"@{Path(archive).resolve(strict=True)}"])
        config = f'header = "Authorization: Bearer {token}"\n'.encode("ascii")
        result = subprocess.run(args, input=config, capture_output=True, check=False, timeout=95)
        if result.returncode:
            raise ReplayHttpError(method, path, f"curl exit {result.returncode}")
        body, separator, status = result.stdout.rpartition(b"\n")
        if not separator or not status.isdigit():
            raise ReplayHttpError(method, path, "invalid HTTP status")
        status = int(status)
        if not 200 <= status < 300:
            raise ReplayHttpError(method, path.split("?", 1)[0], status)
        if not body:
            return None
        return body if binary else json.loads(body)

    @staticmethod
    def sha(value):
        if not ARCHIVE.fullmatch(value):
            raise ValueError("expected lowercase archive SHA-256")
        return value

    def state(self):
        return self._request("GET", "state")

    def recordings(self):
        return self._request("GET", "recordings")

    def stage(self, digest, archive):
        return self._request("PUT", f"staged/{self.sha(digest)}", archive)

    def staged(self, digest):
        return self._request("GET", f"staged/{self.sha(digest)}", binary=True)

    def verify_staged(self, match, digest, chunks, terminal_tick, *, pid=None):
        expected = {"sha256": self.sha(digest), "match_uuid": str(UUID(match)),
                    "chunks": chunks, "terminal_tick": terminal_tick}
        ready = self.state()
        if (ready.get("version") != 1 or ready.get("staged") != expected
                or ready.get("mounted") is not False
                or (pid is not None and str(ready.get("pid")) != str(pid))):
            raise ValueError("native replay API did not retain this exact staged archive")
        return ready

    def stage_verified(self, archive, match, digest, chunks, terminal_tick):
        expected = {"sha256": self.sha(digest), "match_uuid": str(UUID(match)),
                    "chunks": chunks, "terminal_tick": terminal_tick}
        state = self.state()
        if state.get("version") != 1 or state.get("mounted") is not False:
            raise ValueError("native replay state is unavailable or a recording is already mounted")
        if state.get("staged") != expected:
            staged = self.stage(digest, archive)
            if staged != expected:
                raise ValueError("native replay API returned an unexpected staged archive identity")
        return self.verify_staged(match, digest, chunks, terminal_tick)

    def cancel_staged(self):
        return self._request("DELETE", "staged")

    def mount(self, session, carrier, digest):
        session_id, carrier_id = str(UUID(session)), str(UUID(carrier))
        return self._request("POST", f"mount/{session_id}/{carrier_id}/{self.sha(digest)}")

    def mounted_state(self, digest, pid):
        state = self.state()
        pending = state.get("staged") or {}
        if (state.get("version") != 1 or state.get("mounted") is not True
                or str(state.get("pid")) != str(pid) or pending.get("sha256") != self.sha(digest)):
            raise ValueError("mounted native replay identity did not match this game session")
        return state

    def mount_current_recording(self, carrier, digest, pid):
        carrier = str(UUID(carrier))
        state = self.state()
        pending = state.get("staged") or {}
        if (state.get("version") != 1 or state.get("mounted") is not False or state.get("foreground") is not True
                or str(state.get("pid")) != str(pid) or pending.get("sha256") != self.sha(digest)):
            raise ValueError("native game is not ready to mount the verified archive")
        current = [entry for entry in self.recordings()["recordings"]
                   if entry.get("current") is True and entry.get("carrier_uuid") == carrier]
        if len(current) != 1:
            raise ValueError("native replay API cannot identify the exact current carrier")
        session = str(UUID(current[0]["session_uuid"]))
        mounted = self.mount(session, carrier, digest)
        if mounted.get("mounted") is not True or mounted.get("carrier_uuid") != carrier:
            raise ValueError("native replay API mount did not confirm the exact carrier")
        return {"session_uuid": session, "carrier_uuid": carrier, "archive_sha256": digest,
                "state": self.mounted_state(digest, pid)}

    def play(self):
        return self._request("POST", "playback/play")

    def playback_state(self):
        return self._request("GET", "playback/state")

    def restore(self):
        return self._request("POST", "restore")

    def logs(self, cursor):
        if type(cursor) is not int or cursor < 0:
            raise ValueError("expected nonnegative log cursor")
        return self._request("GET", f"logs?after={cursor}")

    def exit_history(self):
        return self._request("GET", "exit-history")

    def reporter_status(self):
        return self._request("GET", "reporter-status")
