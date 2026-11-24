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
