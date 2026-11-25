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
`f4faff7c-generated-blitz-linear.ohreplay.zip` fixture produced by OpenHalcyon.

## Android exit evidence

On Android 11 and later, opening the game or the picker queries the current
package's historical main-process exits once per process on a background
thread. It writes `files/oh-exit-history/summary.json` in app-private storage.
The summary includes the collector PID and time, package, exit PID, epoch
milliseconds, Android reason/status, and an explicit trace status. A normal
game resume also writes `reporter-status.json` with the public Crittercism NDK
installation flag for the new process at that point, or null if unreadable.
This runtime observation does not identify which reporter handled a past exit.

On Android 12 and later the collector asks Android for an associated trace when
the reason is native crash or when Android recorded SIGABRT or SIGSEGV. It saves
the raw debuggerd protobuf only when the process name, UID, PID, signal where
known, and timestamp match. Each saved file is bounded to 4 MiB and recorded
with its SHA-256. Android may return null when no associated trace is retained.
A returned stream that cannot be verified is reported without attaching it
as a native tombstone. Files are local to the app and limited to the retained
query window of at most 32 records.

Use the package's existing QA `run-as` access to read the two JSON files after
a normal launch. Use the listed file name and SHA-256 to copy a saved trace
only when its PID **and** timestamp match the incident. Raw tombstones can
contain process details, so use the summary for the ordinary evidence receipt.

### Standard Crittercism diagnostic build

For an opt-in local comparison, pass `-DiagnosticStandardCrittercism` to
`build.ps1`. This selects the asset composition of the vendor's standard
Crittercism Android agent 5.8.1. It omits only the three hash-verified optional
Crittercism NDK assets. The vendor's standard and NDK artifacts have identical
shared Java files. The game libraries, Java SDK, APK signer and normal default
build remain unchanged.
[Standard artifact](https://repo.maven.apache.org/maven2/com/crittercism/crittercism-android-agent/5.8.1/)
[NDK artifact](https://repo.maven.apache.org/maven2/com/crittercism/crittercism-android-ndk-agent/5.8.1/)

After a normal in-place installation and cold launch, verify the new game PID
in `reporter-status.json`, phase `after_game_activity_resume` and
`crittercism_ndk_installed: false`. This verifies the current SDK state.
Any future native tombstone still depends on what Android retains.

## Local replay HTTP API

Build with `-EnableReplayHttpApi` to enable the diagnostic API. Open the game
or the replay picker normally. The app binds TCP port 17851 on its IPv4
loopback address and creates a random bearer credential in its private
`files/openhalcyon-http-token`. Use the existing authorized device QA
connection once to forward the port and retrieve the credential. Do not
publish the credential or forward the port to another network.

```powershell
adb forward tcp:17851 tcp:17851
$tokenFile = Join-Path $env:LOCALAPPDATA 'OpenHalcyon-replay-http-token'
adb shell run-as com.superevilmegacorp.game cat files/openhalcyon-http-token |
    Set-Content -Encoding ascii $tokenFile
$api = 'http://127.0.0.1:17851'
function Invoke-ReplayCurl {
    $secret = [IO.File]::ReadAllText($tokenFile).Trim()
    if ($secret -cnotmatch '^[0-9a-f]{64}$') { throw 'Invalid local replay API credential' }
    ('header = "Authorization: Bearer {0}"' -f $secret) |
        curl.exe --disable --config - -fsS @args
}
Invoke-ReplayCurl "$api/v1/state"
$sha = (Get-FileHash $bundle -Algorithm SHA256).Hash.ToLowerInvariant()
Invoke-ReplayCurl -T $bundle "$api/v1/staged/$sha"
```

| Method and path | Behavior |
| --- | --- |
| `GET /v1/state` | PID, foreground state, staged bundle identity, active recovery journal and replay read observation |
| `GET /v1/recordings` | Verified native session and carrier UUIDs, with the uniquely current entry marked. Available before mounting |
| `PUT /v1/staged/<sha256>` | Stage one complete, trusted Blitz ZIP. Fixed length, at most 64 MiB. Hash and replay checks precede atomic publication |
| `GET /v1/staged/<sha256>`, `DELETE /v1/staged` | Download the matching staged ZIP or clear the staged slot |
| `POST /v1/mount/<session>/<carrier>/<sha256>` | Back up and mount the staged ZIP at the exact current native recording after verifying its normal settlement screen |
| `POST /v1/playback/play` | Activate the original game's Replay button for the verified HTTP mount on the foreground native settlement screen |
| `GET /v1/playback/state` | Current recognized scene, whether Play was dispatched, and separately the observed original filename reads |
| `POST /v1/restore` | Restore at the carrier settlement before playing, or at the verified replay settlement after observed reads. Call before leaving results |
| `GET /v1/logs?after=0` | Last 200 replay API events in this process. Use `next` as the next cursor and `oldest` to check for a gap |
| `GET /v1/exit-history`, `GET /v1/reporter-status` | App-specific Android exit summary and native reporter status when available |

Control requests have empty bodies. HTTP errors use a bounded JSON error code.
The API does not accept arbitrary file paths or control coordinates. Native
screen actions currently support the verified Chinese layout on Android 8+
at a 2250×1080 game surface, optionally with the observed 90px letterbox.
An unavailable or unrecognized screen returns a conflict. Play dispatch,
native file reads and terminal screen recognition are individually observable.
The terminal screen flag does not verify scores or original file restoration
by itself. The game and picker retain their ordinary controls when needed.
The log cursor is process-scoped and independent of historical exit records.
Pass the same credential file to the host runner with its replay HTTP token
option. The curl helper feeds the authorization header through stdin.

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
Blitz sample `f4faff7c` through its 15–14 settlement at 3:11. With the continuous export, the
generated roster, six individual Blitz point totals, and six terminal equipment counts matched
the host report. The asset is designed for sequential playback from the start. This test covers
that archive and build.

The picker lists the current alias and session-named manifests. Timestamps
are only displayed. An alias is selectable when a verified named session
selector has identical bytes.

The notification overlay gives all three local notification PendingIntents
`FLAG_IMMUTABLE`. Broadcast creation retains `FLAG_UPDATE_CURRENT`.
Cancellation looks up the same component, action and request ID with
`FLAG_NO_CREATE`, then cancels any matching alarm and token. The content tap
still opens the same game Activity. Other PendingIntent users are outside this
change.
