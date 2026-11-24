from pathlib import Path
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import overlay

base = Path(sys.argv[1])
with TemporaryDirectory(prefix="oh-notification-overlay-test-") as folder:
    staged = Path(folder)
    for path in (overlay.NOTIFICATION, overlay.PUBLISHER):
        target = staged / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes((base / path).read_bytes())
    overlay.notifications(staged)
    parent = (staged / overlay.NOTIFICATION).read_text(encoding="utf-8")
    receiver = (staged / overlay.PUBLISHER).read_text(encoding="utf-8")
    clear = parent.split("clearNotifications()V", 1)[1].split(".end method", 1)[0]
    schedule = parent.split("scheduleNotification(ILjava/lang/String;)V", 1)[1].split(".end method", 1)[0]
    assert "0x24000000" in clear and "0xc000000" in schedule
    for method in (clear, schedule):
        assert "NotificationPublisher;" in method
        assert "->LOCAL_NOTIFICATION_ACTION:Ljava/lang/String;" in method
        assert "->setAction(Ljava/lang/String;)" in method
        assert "->getBroadcast(" in method
    assert "0x4000000" in receiver and "invoke-static {p1, v1, v0, v3}" in receiver
    try:
        overlay.notifications(staged)
    except ValueError:
        pass
    else:
        raise AssertionError("A modified base must not be accepted a second time")
print("Three immutable notification operations checked against the stock smali fixture.")

with TemporaryDirectory(prefix="oh-game-entry-overlay-test-") as folder:
    staged = Path(folder)
    game = overlay.NOTIFICATION.with_name("NuoActivityGame.smali")
    target = staged / game
    target.parent.mkdir(parents=True, exist_ok=True)
    baseline = (base / game).read_text(encoding="utf-8")
    target.write_text(baseline, encoding="utf-8")
    overlay.game_replay_entry(staged)
    result = target.read_text(encoding="utf-8")
    first = baseline.index(".method protected onResume()V")
    last = baseline.index(".end method", first)
    new_last = result.index(".end method", first)
    assert baseline[:first] == result[:first]
    assert baseline[last:] == result[new_last:]
    method = result[first:new_last]
    assert method.count("GameReplayOverlay;->refresh") == 1
    assert method.index("INuoLifecycleListener;->onResume") < method.index("GameReplayOverlay;->refresh")
    assert method.index("SDK_INT") < method.index("GameReplayOverlay;->refresh")
print("Stock game Activity preserved except the API-gated view refresh on normal resume.")
