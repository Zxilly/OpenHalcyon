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
**已备录像** in the game, choose the native session for that exact match, and
confirm mounting. The game reads its original chunk filenames even when the
selector text points elsewhere. The picker therefore saves a byte-for-byte
private copy and SHA-256 inventory of the originals before publishing
verified imported chunks at those names. It leaves the native selector
untouched. The recovery journal covers old and imported chunk counts.

Tap the game's **Replay** button. When finished, close Replay and tap
**恢复原录像** in game or **Restore original recording** in the standalone
picker. On a new game process the picker also attempts recovery when the
game first resumes. Recovery verifies the saved original and restores missing
or known imported chunks under the original session and match filenames.
If the native selector has changed or disappeared, recovery leaves it as it
is and retains the private original and recovery index. If the game writes
different data under one of those chunk names, recovery keeps the new data
and the active recovery record. Use **Save original backup** in the standalone
picker to save a verified ZIP of the original selector and chunks for manual
review. That export leaves the pending recovery record in place. **Check
recovery files** reports which files are still original, mounted, missing or
unrecognized. If you need to use another match without resolving a conflict,
**Keep current files and archive backup** ends the active recovery and leaves
all game files untouched. The original stays in private storage. Save a copy
first if you need the archive outside the app. If Android
cannot flush the cache directory after a successful restore, the private
original and recovery index are also retained.

The standalone picker displays chunk-open and access counts, the first
observed chunk indices, and elapsed times. The original filenames contain
verified imported bytes when the observer starts. A later observed change
ends attribution. An absence of events leaves the playback source
undetermined.

On the tested Android 147219 LAN package, the native Replay UI played the generated seat-zero
Blitz sample `f4faff7c` through its 15–14 settlement at 3:11. The generated roster and six
individual Blitz point totals matched the host report. Five heroes displayed more equipment
icons than the host's typed terminal report. Other archives, game modes and client builds have
no physical playback observation in this test.

The picker lists the current alias and session-named manifests. Timestamps
are only displayed. An alias is selectable when a verified named session
selector has identical bytes.

The notification overlay gives all three local notification PendingIntents
`FLAG_IMMUTABLE`. Broadcast creation retains `FLAG_UPDATE_CURRENT`.
Cancellation looks up the same component, action and request ID with
`FLAG_NO_CREATE`, then cancels any matching alarm and token. The content tap
still opens the same game Activity. Other PendingIntent users are outside this
change.
