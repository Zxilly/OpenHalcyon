from pathlib import Path
import sys
from xml.etree import ElementTree as ET
from zipfile import ZipFile, ZIP_STORED

ANDROID = "{http://schemas.android.com/apk/res/android}"
ACTIVITY = "org.openhalcyon.replay.ReplayPickerActivity"


def manifest(root):
    ET.register_namespace("android", ANDROID[1:-1])
    path = root / "AndroidManifest.xml"
    tree = ET.parse(path)
    package = tree.getroot().get("package")
    if package != "com.superevilmegacorp.game":
        raise ValueError("Unexpected base APK package")
    app = tree.getroot().find("application")
    if any(it.get(ANDROID + "name") == ACTIVITY for it in app.findall("activity")):
        raise ValueError("Replay picker already present")
    attrs = {
        "name": ACTIVITY,
        "label": "OpenHalcyon Replay",
        "exported": "true",
        "enabled": "@bool/openhalcyon_replay_picker",
        "taskAffinity": package + ".openhalcyon_replay",
        "launchMode": "singleTask",
        "configChanges": "orientation|screenSize|keyboardHidden",
        "theme": "@android:style/Theme.Material.Light.NoActionBar",
    }
    activity = ET.SubElement(app, "activity", {ANDROID + k: v for k, v in attrs.items()})
    launcher = ET.SubElement(activity, "intent-filter")
    ET.SubElement(launcher, "action", {ANDROID + "name": "android.intent.action.MAIN"})
    ET.SubElement(launcher, "category", {ANDROID + "name": "android.intent.category.LAUNCHER"})
    tree.write(path, encoding="utf-8", xml_declaration=True)
    for folder, enabled in (("values", "false"), ("values-v21", "true")):
        resource = root / "res" / folder / "openhalcyon_replay.xml"
        resource.parent.mkdir(parents=True, exist_ok=True)
        resource.write_text(
            '<resources><bool name="openhalcyon_replay_picker">' + enabled + '</bool></resources>\n',
            encoding="utf-8",
        )


NOTIFICATION = Path("smali/com/superevilmegacorp/nuogameentry/NuoLocalNotification.smali")
PUBLISHER = NOTIFICATION.with_name("NuoLocalNotification$NotificationPublisher.smali")
PENDING_INTENT = "Landroid/app/PendingIntent;"


def replace_once(text, before, after):
    if text.count(before) != 1:
        raise ValueError("The checked notification method changed in the base APK")
    return text.replace(before, after)


def notifications(root):
    outer = root / NOTIFICATION
    text = outer.read_text(encoding="utf-8")
    text = replace_once(
        text,
        "    invoke-direct {v2}, Landroid/content/Intent;-><init>()V",
        """    sget-object v3, Lcom/superevilmegacorp/nuogameentry/NuoLocalNotification;->mActivity:Landroid/app/Activity;

    const-class v4, Lcom/superevilmegacorp/nuogameentry/NuoLocalNotification$NotificationPublisher;

    invoke-direct {v2, v3, v4}, Landroid/content/Intent;-><init>(Landroid/content/Context;Ljava/lang/Class;)V

    sget-object v3, Lcom/superevilmegacorp/nuogameentry/NuoLocalNotification;->LOCAL_NOTIFICATION_ACTION:Ljava/lang/String;

    invoke-virtual {v2, v3}, Landroid/content/Intent;->setAction(Ljava/lang/String;)Landroid/content/Intent;""",
    )
    text = replace_once(
        text,
        "    const/high16 v6, 0x8000000",
        "    # FLAG_NO_CREATE | FLAG_IMMUTABLE\n    const/high16 v6, 0x24000000",
    )
    text = replace_once(
        text,
        "    const/high16 v2, 0x8000000",
        "    # FLAG_UPDATE_CURRENT | FLAG_IMMUTABLE\n    const/high16 v2, 0xc000000",
    )
    outer.write_text(text, encoding="utf-8", newline="\n")
    publisher = root / PUBLISHER
    text = publisher.read_text(encoding="utf-8")
    args = "Landroid/content/Context;ILandroid/content/Intent;I"
    text = replace_once(
        text,
        f"    invoke-static {{p1, v1, v0, v1}}, {PENDING_INTENT}->getActivity({args}){PENDING_INTENT}",
        f"    # FLAG_IMMUTABLE\n    const/high16 v3, 0x4000000\n\n"
        f"    invoke-static {{p1, v1, v0, v3}}, {PENDING_INTENT}->getActivity({args}){PENDING_INTENT}",
    )
    publisher.write_text(text, encoding="utf-8", newline="\n")


def game_replay_entry(root):
    game = root / NOTIFICATION.with_name("NuoActivityGame.smali")
    text = game.read_text(encoding="utf-8")
    start = text.index(".method protected onResume()V")
    end = text.index(".end method", start)
    method = replace_once(
        text[start:end],
        "    return-void",
        "    sget v0, Landroid/os/Build$VERSION;->SDK_INT:I\n\n"
        "    const/16 v1, 0x15\n\n"
        "    if-lt v0, v1, :cond_1\n\n"
        "    invoke-static {p0}, Lorg/openhalcyon/replay/GameReplayOverlay;->refresh(Landroid/app/Activity;)V\n\n"
        "    :cond_1\n"
        "    return-void",
    )
    game.write_text(text[:start] + method + text[end:], encoding="utf-8", newline="\n")


def smali_hashes(root):
    import hashlib

    def semantic_hash(path):
        lines = (line.strip() for line in path.read_text(encoding="utf-8").splitlines())
        normalized = "\n".join(line for line in lines if line and not line.startswith("#"))
        return hashlib.sha256(normalized.encode("utf-8")).hexdigest()

    return {path.relative_to(root): semantic_hash(path) for path in root.glob("smali*/**/*.smali")}


def verify_smali(before, after):
    initial = smali_hashes(before)
    rebuilt = smali_hashes(after)
    if initial != rebuilt:
        mismatch = sorted(set(initial) ^ set(rebuilt) | {
            key for key in initial.keys() & rebuilt.keys() if initial[key] != rebuilt[key]
        })
        raise ValueError(f"Reconstruction changed {len(mismatch)} class listings: {mismatch[:4]}")
    print(f"Verified canonical smali for {len(initial)} classes.")


# The official Crittercism 5.8.1 standard and NDK JARs differ in these
# optional ABI assets (and the NDK distribution's license file).
CRITTERCISM_NDK_ASSETS = {
    "assets/arm64-v8a/lib64libcrittercism-v3.crt": "054380e94973e4f97c9a7a4c2963e2b8960ef2569994c3316ad6cd2e2a78c52f",
    "assets/armeabi-v7a/lib64libcrittercism-v3.crt": "b93ebb6b2f8bb804ec24917921065c80caaecd1d37b2bb45f3a89da81bb269e3",
    "assets/armeabi/lib64libcrittercism-v3.crt": "85547fb1cb2453686dec86dff4f3a2f547a20904b1202915441b42a1b5f571e6",
}


def dex(base, rebuilt, compiled_dex, target, standard_crittercism=False):
    from hashlib import sha256

    with ZipFile(base) as original, ZipFile(rebuilt) as source, ZipFile(target, "x") as output:
        if "classes2.dex" in source.namelist():
            raise ValueError("The supported base has a single dex")
        unchanged = [name for name in original.namelist() if name.startswith(("lib/", "assets/"))]
        for name in unchanged:
            if original.read(name) != source.read(name):
                raise ValueError(f"Rebuild modified existing payload: {name}")
        omitted = CRITTERCISM_NDK_ASSETS if standard_crittercism else {}
        for name, digest in omitted.items():
            if name not in unchanged or sha256(original.read(name)).hexdigest() != digest:
                raise ValueError(f"Expected official optional Crittercism NDK asset: {name}")
        for entry in source.infolist():
            if entry.filename in omitted:
                continue
            if entry.filename.startswith("META-INF/") and entry.filename.endswith((".RSA", ".DSA", ".SF", "MANIFEST.MF")):
                continue
            output.writestr(entry, source.read(entry))
        output.write(compiled_dex, "classes2.dex", ZIP_STORED)


if __name__ == "__main__":
    operation, *args = sys.argv[1:]
    if operation == "manifest":
        manifest(*map(Path, args))
    elif operation == "notification":
        notifications(*map(Path, args))
    elif operation == "game-replay-entry":
        game_replay_entry(*map(Path, args))
    elif operation == "verify-smali":
        verify_smali(*map(Path, args))
    elif operation in ("dex", "dex-standard-crittercism"):
        dex(*map(Path, args), standard_crittercism=operation == "dex-standard-crittercism")
    else:
        raise ValueError("Unknown overlay operation")
