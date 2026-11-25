import argparse, hashlib, json, msvcrt, os, re, shutil, sqlite3, time, uuid, xml.etree.ElementTree as ET
from datetime import datetime
from pathlib import Path
from native_crash_evidence import (
    RUNNER_PRIORITY_FILENAME, RUNNER_PRIORITY_SECONDS, atomic_write, release_runner_priority,
)
from native_replay_failure_context import failure_context
from native_replay_http import ReplayHttp
from native_replay_viewport import (
    SIDE_INSET, compare_native_region, draft_start_offset, native_inset, open_rgb, physical_click,
)

ROOT = Path(os.environ.get('OH_NATIVE_REPLAY_QA_ROOT', Path(__file__).resolve().parent)).resolve()
CONTROL = ROOT / 'passive-game-crashes-20261124'
DB = ROOT.parent / 'platform.sqlite'

def now(): return datetime.now().astimezone().isoformat(timespec='milliseconds')
def dbrows():
    with sqlite3.connect(DB.as_uri() + '?mode=ro', uri=True, timeout=3) as db:
        return db.execute("select id,phase from matches where mode='blitz_bots_solo' order by offered_at desc limit 20").fetchall()

DOCUMENTS_PACKAGE = "com.google.android.documentsui"


def behind_keyguard(root):
    visible_lock_resources = {
        "com.android.systemui:id/keyguard_message_area_container",
        "com.android.systemui:id/miui_keyguard_clock_container",
    }
    return any(node.get("resource-id") in visible_lock_resources for node in root.iter("node"))


def documents_open(root):
    return any(node.get("package") == DOCUMENTS_PACKAGE for node in root.iter("node"))


def document_row_click(root, filename):
    titles = [node for node in root.iter("node")
              if node.get("package") == DOCUMENTS_PACKAGE and node.get("text") == filename]
    if len(titles) != 1:
        return None
    parents = {child: parent for parent in root.iter() for child in parent}
    row = titles[0]
    while row is not None and not row.get("resource-id", "").endswith(":id/item_root"):
        row = parents.get(row)
    if row is None or row.get("clickable") != "true" or row.get("enabled") != "true":
        return None
    bounds = ui_bounds(row)
    if bounds is None:
        return None
    left, top, right, bottom = bounds
    # The scrolling list may report file text behind its sticky toolbar.
    # Use only the uncovered part of the clickable row, away from Preview.
    for node in root.iter("node"):
        if node.get("package") != DOCUMENTS_PACKAGE or not node.get(
                "resource-id", "").endswith(":id/collapsing_toolbar"):
            continue
        toolbar = ui_bounds(node)
        if toolbar and top < toolbar[3] and left < toolbar[2] and toolbar[0] < right:
            top = toolbar[3]
    if right - left < 48 or bottom - top < 48:
        return None
    return left + (right - left) * 2 // 5, (top + bottom) // 2


def ui_bounds(node):
    bounds = re.fullmatch(r"\[(\d+),(\d+)\]\[(\d+),(\d+)\]", node.get("bounds", ""))
    return tuple(map(int, bounds.groups())) if bounds else None


def staging_confirmation(root, chunks):
    for node in root.iter("node"):
        text = node.get("text", "")
        if f"Archive verified and staged ({chunks} chunks)" in text:
            return True
    return False


def fresh_session_pid(restart, status):
    before = str(restart.get("previous_pid") or "")
    launched = str(restart.get("pid") or "")
    observed = str(status.get("pid") or "")
    if (restart.get("intentional_restart") is not True or (before and not before.isdecimal())
            or not observed.isdecimal() or observed == "0" or observed == before
            or (launched and launched != observed)):
        raise ValueError("fresh game session not verified")
    return observed


def draft_resume_carrier(previous, room, digest, active, mounted_room):
    error = previous.get("error", "")
    draft_rejected = error.startswith("unexpected screen draft difference ") or error == "draft Start Game text not recognized"
    if (previous.get("status") != "failed" or previous.get("room") != room
            or previous.get("archive_sha256") != digest
            or not draft_rejected):
        raise ValueError("previous job did not stop at the draft check")
    carrier = str(uuid.UUID(previous["carrier_room"]))
    if active != [carrier] or mounted_room != carrier:
        raise ValueError("previous carrier is no longer the unique active room")
    return carrier


def can_resume_process(context, status):
    pid = status.get("pid")
    return (pid is not None and str(pid).isdigit()
            and context.get("expected_pid") == int(pid) == context.get("observed_pid")
            and context.get("exit_census_available") is True and context.get("exits") == [])


def command(action, owned=None, timeout_seconds=120, **fields):
    label = "job" + uuid.uuid4().hex[:12]
    request = {"id": label, "action": action, **fields}
    pending = CONTROL / "ui-request.json"
    if pending.exists():
        raise RuntimeError("UI queue already occupied")
    temporary = CONTROL / ("request-" + label + ".tmp")
    temporary.write_text(json.dumps(request), encoding="utf-8")
    os.replace(temporary, pending)
    result = CONTROL / ("ui-" + label + ".json")
    deadline = time.monotonic() + timeout_seconds
    while time.monotonic() < deadline:
        if result.exists():
            response = json.loads(result.read_text(encoding="utf-8"))
            if response.get("id") != label:
                raise RuntimeError("controller response identity mismatch")
            if owned is not None:
                owned.append(result.name)
                for name in (response.get("capture"), response.get("frames")):
                    if name in {f"ui-{label}.png", f"frames-{label}"}:
                        owned.append(name)
            return response
        time.sleep(.5)
    raise TimeoutError("controller did not acknowledge " + action)


def cleanup(jobpath):
    """Retire only assets proven created by an independently accepted job."""
    job = json.loads(Path(jobpath).read_text(encoding="utf-8-sig"))
    room = str(uuid.UUID(job["room"]))
    expected = job["bundle_sha256"].lower()
    receipt = json.loads(Path(job["device_result"]).read_text(encoding="utf-8"))
    accepted = json.loads(Path(job["acceptance"]).read_text(encoding="utf-8"))
    if not (re.fullmatch(r"[0-9a-f]{64}", expected)
            and receipt.get("status") == "completed" and accepted.get("status") == "accepted"
            and receipt.get("room") == accepted.get("room") == room
            and receipt.get("archive_sha256") == expected):
        raise ValueError("cleanup requires exact independent acceptance and device archive digest")
    root = CONTROL.resolve(strict=True)
    owned = set(receipt["controller_files"])
    entries = []
    for name in sorted(owned):
        if not re.fullmatch(r"(?:ui-job[0-9a-f]{12}\.(?:json|png)|frames-job[0-9a-f]{12})", name):
            raise ValueError("invalid controller-owned evidence name")
        path = root / name
        if path.is_symlink() or path.resolve().parent != root:
            raise ValueError("controller-owned evidence escaped its root")
        entries.append(path)
    with (ROOT / "native-replay-runner.lock").open("a+b") as lock:
        lock.seek(0)
        msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
        response_files = []
        if receipt.get("owns_staged_archive", True):
            response = command("remove-job-file", owned=response_files, sha256=expected)
            if not isinstance(response.get("removed"), bool):
                raise RuntimeError("controller did not confirm cleanup of this staged archive")
        for path in [*entries, *(root / name for name in response_files)]:
            if path.is_dir():
                shutil.rmtree(path)
            else:
                path.unlink(missing_ok=True)
        if receipt.get("owns_staged_archive", True):
            (root / f"staged-owned-{expected}").unlink(missing_ok=True)


def main(jobpath, resume_draft=None):
    job = json.loads(Path(jobpath).read_text(encoding='utf-8-sig'))
    room = str(uuid.UUID(job['room']))
    assert job['version'] == 1
    dest = Path(job['device_directory']).resolve()
    dest.mkdir(parents=True, exist_ok=False)
    resultfile = Path(job['device_result']).resolve()
    if resultfile.parent != dest: raise ValueError('device_result must be inside output directory')
    result = {'version': 1, 'room': room, 'status': 'failed', 'started_at': now()}
    owned = []
    frame_dir = None
    expected_pid = None
    phase = "prepare"
    priority = CONTROL / RUNNER_PRIORITY_FILENAME
    token = uuid.uuid4().hex

    token_file = os.environ.get("OH_NATIVE_REPLAY_API_TOKEN_FILE")
    replay_api = ReplayHttp(token_file) if token_file and not resume_draft else None

    def save():
        result["controller_files"] = owned
        resultfile.write_text(json.dumps(result, indent=2, ensure_ascii=False), encoding="utf-8")

    def request(action, **fields):
        return command(action, owned=owned, **fields)

    def screenshot(name):
        row=request('capture'); source=CONTROL/row['capture']; target=dest/(name+'.png'); shutil.copy2(source,target); return target
    def tree(save_as=None):
        raw = request("inspect-dialog")["ui"]
        root = ET.fromstring(raw)
        if behind_keyguard(root):
            (dest / "blocked-keyguard.xml").write_text(raw, encoding="utf-8")
            raise RuntimeError("Android device is locked; unlock it with its normal screen controls")
        if save_as:
            (dest / save_as).write_text(raw, encoding="utf-8")
        return root
    def tap_text(text, contains=False):
        root=tree(); nodes=[n for n in root.iter('node') if ((text in n.get('text','')) if contains else n.get('text','').strip().casefold()==text.casefold())]
        if len(nodes)!=1: raise RuntimeError('expected one UI element: '+text+' found '+str(len(nodes)))
        m=re.fullmatch(r'\[(\d+),(\d+)\]\[(\d+),(\d+)\]',nodes[0].get('bounds',''))
        if not m: raise RuntimeError('UI element missing bounds')
        a,b,c,d=map(int,m.groups()); request('tap',x=(a+c)//2,y=(b+d)//2)
    def texts(): return [n.get('text','') for n in tree().iter('node')]
    def require_screen(name, reference, box, threshold=18):
        raw = screenshot(name)
        try:
            diff, offset = compare_native_region(open_rgb(raw), open_rgb(CONTROL / reference), box)
        except ValueError as error:
            raise RuntimeError(f"unexpected screen {name}: {error}") from error
        if diff > threshold:
            raise RuntimeError(f"unexpected screen {name} difference {diff:.2f}")
        return offset

    def tap_native(x, y, offset):
        # Accessibility XML is already physical and continues through tap_text.
        x, y = physical_click(x, y, offset)
        request("tap", x=x, y=y)

    try:
        with (ROOT/'native-replay-runner.lock').open('a+b') as lock:
            lock.seek(0); msvcrt.locking(lock.fileno(),msvcrt.LK_NBLCK,1)
            try:
                archive=Path(job['bundle']).resolve(strict=True); digest=hashlib.sha256(archive.read_bytes()).hexdigest()
                if digest!=job['bundle_sha256'].lower(): raise ValueError('archive hash mismatch')
                expected=json.loads(Path(job['host_expected']).read_text(encoding='utf-8-sig'))
                if str(uuid.UUID(expected['room']))!=room: raise ValueError('host witness room mismatch')
                chunks=expected['chunks']; chunks = len(chunks) if isinstance(chunks,list) else int(chunks)
                if not 1 <= chunks <= 10000: raise ValueError('invalid chunk count')
                result['archive_sha256']=digest
                if not resume_draft and any(p not in ('finished','aborted') for _,p in dbrows()): raise RuntimeError('host is not idle')
                atomic_write(priority, json.dumps({"token": token, "until": time.time() + RUNNER_PRIORITY_SECONDS}))
                if replay_api is None:
                    staged = request("stage-job-file", source=str(archive), sha256=digest,
                                     reuse_verified=job.get("reuse_verified_staging") is True)
                    if staged.get("sha256") != digest or staged.get("filename") != digest + ".zip":
                        raise RuntimeError("controller did not confirm staging ownership and digest")
                    result["owns_staged_archive"] = staged.get("owned_by_this_job", True)
                else:
                    stage = replay_api.stage_verified(archive, room, digest, chunks, expected["terminal_tick"])
                    atomic_write(dest / "staged.api.json", json.dumps(stage, indent=2))
                    result["api_staging"] = "staged.api.json"
                    result["owns_staged_archive"] = False
                if not resume_draft:
                    if replay_api is None:
                        request('launch-replay-picker'); time.sleep(2)
                        tree()
                        # The picker retains scroll; move to top and demand its real labels.
                        request('scroll-landscape-up'); time.sleep(1)
                        t=texts()
                        if any('A replay is mounted' in s for s in t): raise RuntimeError('previous recording still mounted')
                        tap_text('Choose and stage replay ZIP'); time.sleep(1)
                        filename = digest + ".zip"
                        for attempt in range(4):
                            picker = tree()
                            target = document_row_click(picker, filename)
                            if target:
                                break
                            if attempt == 3:
                                raise RuntimeError("archive has no visible file row in SAF after bounded scrolling")
                            request("scroll-landscape")

                        for selection in range(2):
                            request("tap", x=target[0], y=target[1])
                            for refresh in range(4):
                                time.sleep(1)
                                window = tree("staging-window.xml")
                                if staging_confirmation(window, chunks):
                                    break
                                if documents_open(window):
                                    break
                            if staging_confirmation(window, chunks):
                                break
                            target = document_row_click(window, filename)
                            if not target or selection == 1:
                                raise RuntimeError("staging not confirmed")
                        screenshot("staged")
                    if any(state not in ("finished", "aborted") for _, state in dbrows()):
                        raise RuntimeError("host became occupied before the intentional game restart")
                    restart = request("fresh-game-session")
                    result["intentional_session_restart"] = {
                        "requested_at": restart.get("time"),
                        "previous_pid": restart.get("previous_pid"),
                        "launched_pid": restart.get("pid"),
                        "confirmed": restart.get("intentional_restart") is True,
                    }
                    status = request("game-status")
                    pid = fresh_session_pid(restart, status)
                    expected_pid = pid
                    result["intentional_session_restart"]["observed_pid"] = int(pid)
                    old_exits = {(x["pid"], x["time"]) for x in status["exit_info"]}
                    for attempt in range(6):
                        try:
                            offset = require_screen("home", "ui-linear-home.png", (1730, 860, 2208, 1029), 25)
                            break
                        except RuntimeError:
                            if attempt == 5:
                                raise
                            time.sleep(1)
                    if str(request("game-status").get("pid") or "") != pid:
                        raise RuntimeError("fresh game session changed before opening the lobby")
                    if replay_api is not None:
                        baseline = replay_api.verify_staged(
                            room, digest, chunks, expected["terminal_tick"], pid=pid)
                        atomic_write(dest / "fresh-session.api.json", json.dumps(baseline, indent=2))
                        screenshot("staged")
                    tap_native(1940, 944, offset); time.sleep(2)
                    offset = require_screen('modes','ui-qa-mode.png',(1612,607,2052,960),20)
                    tap_native(1840, 750, offset); time.sleep(2)
                    offset = require_screen('solo','ui-qa-solo-screen.png',(995,225,1434,963),20)
                    tap_native(1210, 550, offset); time.sleep(2)
                    offset = require_screen('difficulty','ui-qa-difficulty.png',(1025,550,1404,655),20)
                    before={i for i,_ in dbrows()}; tap_native(1210, 604, offset)
                    deadline=time.monotonic()+50; carrier=None
                    while time.monotonic()<deadline:
                        new=[i for i,_ in dbrows() if i not in before]
                        if len(new)>1: raise RuntimeError('multiple new carrier rooms')
                        if new: carrier=str(uuid.UUID(new[0])); break
                        time.sleep(1)
                    if not carrier: raise RuntimeError('carrier room not found')
                    result['carrier_room']=carrier
                    phase = "carrier"
                    (CONTROL/'auto-mount-room.txt').write_text(carrier, encoding='ascii')
                    time.sleep(4)
                else:
                    previous = json.loads(Path(resume_draft).read_text(encoding="utf-8"))
                    active = [identifier for identifier, state in dbrows()
                              if state not in ("finished", "aborted")]
                    mount_room = (CONTROL / "auto-mount-room.txt").read_text(encoding="ascii")
                    carrier = draft_resume_carrier(previous, room, digest, active, mount_room)
                    if staged.get("owned_by_this_job") is not False:
                        raise ValueError("previously staged archive was not preserved")
                    evidence = Path(resume_draft).with_name("failure-context.json")
                    context = json.loads(evidence.read_text(encoding="utf-8"))
                    status = request("game-status")
                    pid = status["pid"]
                    if not can_resume_process(context, status):
                        raise ValueError("previous carrier game process continuity unverified")
                    expected_pid = pid
                    old_exits = {(x["pid"], x["time"]) for x in status["exit_info"]}
                    shutil.copy2(Path(resume_draft).with_name("staged.png"), dest / "staged.png")
                    result["carrier_room"] = carrier
                    result["previous_draft_attempt"] = str(Path(resume_draft).resolve())
                    phase = "carrier"
                draft = screenshot("draft")
                offset = draft_start_offset(open_rgb(draft), open_rgb(CONTROL / "ui-linear-pick-screen.png"))
                tap_native(1210, 980, offset)
                row=request('observe-match', auto_mount=True, chunks=chunks, pid=pid,
                            api_mount=replay_api is not None, archive_sha256=digest)
                frame_dir=CONTROL/row['frames']
                phase = "observing"
                deadline=time.monotonic()+750
                while time.monotonic()<deadline:
                    if (frame_dir/'failure.json').exists(): raise RuntimeError((frame_dir/'failure.json').read_text())
                    if (frame_dir/'complete.json').exists(): break
                    time.sleep(1)
                else: raise TimeoutError('match or playback did not finish')
                # A changed process or any new package exit is never accepted.
                final=request('game-status')
                new_exits=[x for x in final['exit_info'] if (x['pid'],x['time']) not in old_exits]
                result['process_exits']=new_exits
                if final['pid']!=pid or new_exits: raise RuntimeError('new process exit during capture')
                shutil.copytree(frame_dir,dest/'frames')
                frames=[]
                for line in (dest/'frames'/'playback.jsonl').read_text(encoding='utf-8').splitlines():
                    entry=json.loads(line); entry['image']='frames/playback-%04d.png'%entry['index']; frames.append(entry)
                if not any(x['scene']=='hud' for x in frames) or frames[-1]['scene']!='settled': raise RuntimeError('playback not observed through terminal')
                (dest/'playback-frames.jsonl').write_text(''.join(json.dumps(x)+'\n' for x in frames),encoding='utf-8')
                result.update(carrier_settlement='frames/settlement.png',playback_frames='playback-frames.jsonl',process_samples='frames/context.jsonl',playback_selected_at=frames[0]['time'],observation_ended_at=frames[-1]['time'])
                phase = "restore"
                if replay_api is not None:
                    mount_receipt = dest / "frames/mount.api.json"
                    if not mount_receipt.is_file() or not (dest / "frames/playback-start.api.json").is_file():
                        raise RuntimeError("native replay API mount or playback request receipt missing")
                    observation = replay_api.mounted_state(digest, pid)
                    terminal = replay_api.playback_state()
                    if terminal.get("scene") != "replay_settlement" or terminal.get("playback_requested") is not True:
                        raise RuntimeError("native replay API did not confirm the completed replay scene")
                    atomic_write(dest / "playback-terminal.api.json", json.dumps(terminal, indent=2))
                    result["playback_terminal_api"] = "playback-terminal.api.json"
                    atomic_write(dest / "native-chunk-access.api.json", json.dumps(observation, indent=2))
                    result["native_chunk_access_api"] = "native-chunk-access.api.json"
                    restored = replay_api.restore()
                    if restored.get("mounted") is not False:
                        raise RuntimeError("native replay API did not confirm restoration")
                    state = replay_api.verify_staged(room, digest, chunks, expected["terminal_tick"], pid=pid)
                    atomic_write(dest / "restore.api.json", json.dumps({"response": restored, "state": state}, indent=2))
                    result["restore_api"] = "restore.api.json"
                    result["mount_api"] = "frames/mount.api.json"
                    result["playback_request_api"] = "frames/playback-start.api.json"
                    screenshot("restore")
                    result["restore"] = "restore.png"
                else:
                    terminal_origin = native_inset(open_rgb(dest / frames[-1]["image"]))
                    if terminal_origin is None:
                        raise RuntimeError("unable to locate settlement viewport for safe exit")
                    tap_native(2130, 850, terminal_origin - SIDE_INSET)
                    request('launch-replay-picker'); time.sleep(2)
                    observer_xml=request('inspect-dialog')['ui']
                    (dest/'native-chunk-access.xml').write_text(observer_xml,encoding='utf-8')
                    result['native_chunk_access_ui']='native-chunk-access.xml'
                    if not re.search(r'\b\d+ chunks? opened, \d+ accessed\.', observer_xml): raise RuntimeError('chunk observation missing')
                    screenshot('native-chunk-access'); result['native_chunk_access']='native-chunk-access.png'
                    request('scroll-landscape'); tap_text('Restore original recording'); time.sleep(1)
                    t=texts()
                    if 'Restore original recording?' not in t or 'Close Replay in the game first.' not in t: raise RuntimeError('restore confirmation mismatch')
                    tap_text('Restore'); time.sleep(2)
                    # Snapshot the restored control state; normal picker must disable restore.
                    r=tree(); restore=[n for n in r.iter('node') if n.get('text','')=='Restore original recording']
                    if len(restore)!=1 or restore[0].get('enabled')!='false': raise RuntimeError('restore not confirmed')
                    screenshot('restore'); result['restore']='restore.png'
                    request('scroll-landscape-up')
                    restore_xml=request('inspect-dialog')['ui']
                    (dest/'restore.xml').write_text(restore_xml,encoding='utf-8')
                    result['restore_ui']='restore.xml'
                    if 'Original recording restored.' not in restore_xml: raise RuntimeError('restoration message missing')
                result['status']='completed'; result['ended_at']=now(); save(); return 0
            finally:
                release_runner_priority(CONTROL, token)
                lock.seek(0); msvcrt.locking(lock.fileno(),msvcrt.LK_UNLCK,1)
    except Exception as error:
        result["error"] = str(error)
        result["ended_at"] = now()
        phase_marker = None
        watchdog = None
        last_passive = None
        if frame_dir and frame_dir.exists():
            (frame_dir / "stop").touch()
            try:
                shutil.copytree(frame_dir, dest / "failure-frames", dirs_exist_ok=True)
                phase_path = frame_dir / "capture-phase.json"
                if phase_path.is_file():
                    phase_marker = json.loads(phase_path.read_text(encoding="utf-8"))
                failure_path = frame_dir / "failure-context.json"
                if failure_path.is_file():
                    watchdog = json.loads(failure_path.read_text(encoding="utf-8"))
                context_path = frame_dir / "context.jsonl"
                if context_path.is_file():
                    last_passive = json.loads(context_path.read_text(encoding="utf-8").splitlines()[-1])
            except (OSError, ValueError, IndexError):
                pass
        snapshot = None
        if expected_pid:
            try:
                # The lock-owning controller reads package/PID status only.
                with (ROOT / "native-replay-runner.lock").open("a+b") as lock:
                    lock.seek(0)
                    msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
                    snapshot = command("game-status", owned=owned, timeout_seconds=25)
            except (OSError, ValueError, RuntimeError):
                pass
        context = failure_context(phase, expected_pid, result["started_at"], result["ended_at"],
                                  phase_marker, watchdog, snapshot, last_passive)
        evidence_paths = []
        for exit_row in context["exits"]:
            stamp = datetime.fromisoformat(exit_row["timestamp"]).strftime("%Y-%m-%d_%H-%M-%S.%f")[:-3]
            evidence_paths.append(str(CONTROL / f"{stamp}-pid{exit_row['pid']}"))
        if evidence_paths:
            context["native_evidence_directories"] = evidence_paths
        (dest / "failure-context.json").write_text(json.dumps(context, indent=2) + "\n", encoding="utf-8")
        result["failure_context"] = "failure-context.json"
        save()
        return 1

if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--job")
    mode.add_argument("--cleanup-job")
    parser.add_argument("--resume-draft")
    args = parser.parse_args()
    if args.cleanup_job:
        cleanup(args.cleanup_job)
    else:
        raise SystemExit(main(args.job, args.resume_draft))
