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


def dex(base, rebuilt, compiled_dex, target):
    with ZipFile(base) as original, ZipFile(rebuilt) as source, ZipFile(target, "x") as output:
        if "classes2.dex" in source.namelist():
            raise ValueError("The supported base has a single dex")
        unchanged = ["classes.dex"]
        unchanged.extend(n for n in original.namelist() if n.startswith(("lib/", "assets/")))
        for name in unchanged:
            if original.read(name) != source.read(name):
                raise ValueError(f"Rebuild modified existing payload: {name}")
        for entry in source.infolist():
            if entry.filename.startswith("META-INF/") and entry.filename.endswith((".RSA", ".DSA", ".SF", "MANIFEST.MF")):
                continue
            output.writestr(entry, source.read(entry))
        output.write(compiled_dex, "classes2.dex", ZIP_STORED)


if __name__ == "__main__":
    operation, *args = sys.argv[1:]
    if operation == "manifest":
        manifest(*map(Path, args))
    elif operation == "dex":
        dex(*map(Path, args))
    else:
        raise ValueError("Unknown overlay operation")
