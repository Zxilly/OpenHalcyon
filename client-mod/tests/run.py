from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[1]
sdk, bundle, *native_caches = map(Path, sys.argv[1:])
json_sources = sdk / "sources" / "android-36" / "org" / "json"
if not (json_sources / "JSONObject.java").is_file():
    raise SystemExit("Android SDK sources/android-36 are required for host tests.")

with TemporaryDirectory(prefix="oh-replay-tests-") as temp:
    temp = Path(temp)
    sources = []
    for path in sorted(json_sources.glob("*.java")):
        # SDK implementations use Android build annotations unavailable to desktop javac.
        source = re.sub(r"^import (?:static )?(?:android|libcore)\.[^;]+;\s*", "", path.read_text(), flags=re.M)
        source = re.sub(r"@(?:UnsupportedAppUsage|SystemApi|NonNull|Nullable)(?:\([^)]*\))?\s*", "", source)
        target = temp / path.name
        target.write_text(source, encoding="utf-8")
        sources.append(target)
    sources.extend([ROOT / "src/org/openhalcyon/replay/ReplayBundle.java", ROOT / "src/org/openhalcyon/replay/ReplaySelection.java", ROOT / "src/org/openhalcyon/replay/PendingReplay.java", ROOT / "src/org/openhalcyon/replay/ReplayNameSwap.java", ROOT / "tests/ReplayBundleTest.java", ROOT / "tests/ReplayPvpTest.java", ROOT / "tests/ReplayNameSwapTest.java"])
    sources.extend([ROOT / "src/org/openhalcyon/replay/TombstoneIdentity.java", ROOT / "tests/TombstoneIdentityTest.java"])
    for name in ("ReplayHttpServer", "ReplaySettlement"):
        sources.extend([ROOT / "src/org/openhalcyon/replay" / (name + ".java"), ROOT / "tests" / (name + "Test.java")])
    subprocess.run(["javac", "-encoding", "UTF-8", "-d", temp, *sources], check=True)
    subprocess.run(["java", "-classpath", temp, "org.openhalcyon.replay.ReplayBundleTest", bundle, *native_caches], check=True)
    subprocess.run(["java", "-classpath", temp, "org.openhalcyon.replay.ReplayNameSwapTest", bundle], check=True)
    subprocess.run(["java", "-classpath", temp, "org.openhalcyon.replay.TombstoneIdentityTest"], check=True)
    for name in ("ReplayHttpServer", "ReplaySettlement"):
        subprocess.run(["java", "-classpath", temp, "org.openhalcyon.replay." + name + "Test"], check=True)

    subprocess.run(["java", "-classpath", temp, "org.openhalcyon.replay.ReplayPvpTest"], check=True)
