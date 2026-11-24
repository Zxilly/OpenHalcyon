from pathlib import Path
import sys
from tempfile import TemporaryDirectory
from zipfile import ZipFile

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

with TemporaryDirectory(prefix="oh-crittercism-assets-test-") as folder:
    root = Path(folder)
    stock = root / "stock.apk"
    rebuilt = root / "rebuilt.apk"
    secondary = root / "classes2.dex"
    normal = root / "normal.apk"
    diagnostic = root / "diagnostic.apk"
    secondary.write_bytes(b"second dex")
    shared = {
        "assets/example": b"asset",
        "classes.dex": b"primary dex",
        "lib/arm64-v8a/libGameKindred.so": b"engine",
    }
    optional = {name: (base / name).read_bytes() for name in overlay.CRITTERCISM_NDK_ASSETS}

    def write_apk(path, ndk_assets):
        with ZipFile(path, "w") as apk:
            for name, content in (shared | ndk_assets).items():
                apk.writestr(name, content)

    write_apk(stock, optional)
    write_apk(rebuilt, optional)
    overlay.dex(stock, rebuilt, secondary, normal)
    overlay.dex(stock, rebuilt, secondary, diagnostic, standard_crittercism=True)
    with ZipFile(normal) as default, ZipFile(diagnostic) as standard:
        assert set(default.namelist()) - set(standard.namelist()) == optional.keys()
        assert set(standard.namelist()) == shared.keys() | {"classes2.dex"}
        assert all(default.read(name) == standard.read(name) for name in standard.namelist())

    unexpected = optional | {next(iter(optional)): b"not the published dependency"}
    write_apk(stock, unexpected)
    write_apk(rebuilt, unexpected)
    try:
        overlay.dex(stock, rebuilt, secondary, root / "unexpected.apk", standard_crittercism=True)
    except ValueError as error:
        assert "Expected official optional Crittercism NDK asset" in str(error)
    else:
        raise AssertionError("Unknown optional asset content was accepted")
print("Standard Crittercism packaging checked against official optional asset hashes.")
