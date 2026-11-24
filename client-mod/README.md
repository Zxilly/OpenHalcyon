# CE replay picker

This directory builds the source-owned Android activity into a copy of the
Vainglory CE 4.13.4 LAN APK. The added launcher icon is **OpenHalcyon Replay**.
It accepts a local replay bundle through Android's document picker. The original
game and its launcher still use the existing package. The overlay preserves the native libraries, game assets, SDK metadata and
permissions. The primary dex changes only the stock local-notification class
and its receiver so Android 12+ can suspend the game without an invalid
PendingIntent.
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

Selection is experimental. Finish a native match and leave its results screen
open with Replay closed. Open the separate picker from the launcher, choose the
ZIP and confirm the current recording shown by the picker. Return to the game
through Recents and open Replay. Use **Restore original recording** when done.
The picker lists the current alias and session-named manifests. Pick the exact match shown on the results screen. Timestamps are display only. The picker requires a paired-UUID text selector and a complete current native
recording. It keeps the selected native session UUID first and uses the
imported match UUID second. Its write targets are new or byte-identical
chunks. It backs up the active selector before replacing it. Restore
preserves a later native selection. Android playback still requires device
verification.

The notification overlay gives all three local notification PendingIntents
`FLAG_IMMUTABLE`. Broadcast creation retains `FLAG_UPDATE_CURRENT`.
Cancellation looks up the same component, action and request ID with
`FLAG_NO_CREATE`, then cancels any matching alarm and token. The content tap
still opens the same game Activity. Other PendingIntent users are outside this
change.

The current alias is selectable when its contents match the verified named
session selector byte for byte. A standalone alias remains read-only.
