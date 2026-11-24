# CE replay picker

This directory builds the source-owned Android activity into a copy of the
Vainglory CE 4.13.4 LAN APK. The added launcher icon is **OpenHalcyon Replay**.
It accepts a local replay bundle through Android's document picker. The original
game and its launcher still use the existing package. The overlay preserves the native libraries, game assets, SDK metadata and
permissions. The primary dex changes only the stock local-notification class,
its receiver and the game Activity. The game Activity refreshes the staged-replay
button after its ordinary resume callback, on API 21 and later.
The picker is available on Android 5.0 and newer.

## Build and test on Windows

Use JDK 17 or newer, Python 3, Apktool 3.0.3, Android SDK platform 34 and build
tools 36.0.0. The input is the original LAN package with SHA-256
`4332c5fbb2d36a1896e41e4acbbedd8b2156686ec686020a207df5f0594d109f`.
Provide the existing signing key and its alias. Pass the passwords via
`OH_ANDROID_KEYSTORE_PASS` and `OH_ANDROID_KEY_PASS` in the build process
environment.

```powershell
./client-mod/build.ps1 -BaseApk $base -OutputApk $output -Keystore $store -KeyAlias $alias
python ./client-mod/tests/run.py "$env:LOCALAPPDATA/Android/Sdk" $bundle
python -B ./client-mod/tests/test_overlay.py $decodedStockApk
```

The build works on a temporary copy, requires a new output path, checks that
the original APK certificate matches the output certificate and verifies APK
alignment. It compares the re-disassembled primary dex against the expected
class listings after applying the notification compatibility change. JVM tests also require Android SDK sources for API 36. They use the
`f4faff7c-generated-blitz.ohreplay.zip` fixture produced by OpenHalcyon.

## Replay scope

The picker accepts the version 1 OpenHalcyon seat-zero Blitz ZIP exported by
the host tool. It checks the fixed ZIP layout, chunk sizes, SHA-256, ordered
record times, opening mode, terminal tick, final team scores and winner. The
hashes provide an integrity check against the bundle's manifest. Obtain the
bundle from a trusted exporter.

Before playing, open **OpenHalcyon Replay** and choose the ZIP. It copies and
verifies the archive into app-private storage, so the staged file survives
Activity and process recreation. A failed replacement preserves the previously
staged file. Use **Cancel staged replay** to clear it.

Finish a native match and leave its results open with Replay closed. Tap
**已备录像** in the game itself, choose the matching native session, and confirm
mounting. Then tap the game's **Replay** button. The mount dialog stays within
the game Activity. Open the standalone picker after viewing to inspect the
original-versus-mounted chunk access counts and to restore the original
recording. Access observation records only counts and first elapsed times.
An absence of recorded events leaves the playback source undetermined.

The picker lists the current alias and session-named manifests. Timestamps are
for display. A selectable recording needs a complete native chunk set and the
paired-UUID text format. The picker keeps the original native session UUID
first and uses the imported match UUID second. It stages new or byte-identical
chunks and backs up the selector before replacing it. Restore preserves any
later native selection. An alias can be selected when a verified named
session selector has the same contents. Android playback still requires
device verification.

The notification overlay gives all three local notification PendingIntents
`FLAG_IMMUTABLE`. Broadcast creation retains `FLAG_UPDATE_CURRENT`.
Cancellation looks up the same component, action and request ID with
`FLAG_NO_CREATE`, then cancels any matching alarm and token. The content tap
still opens the same game Activity. Other PendingIntent users are outside this
change.

The current alias is selectable when its contents match the verified named
session selector byte for byte. A standalone alias remains read-only.
