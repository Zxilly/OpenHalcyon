package org.openhalcyon.replay;

import android.content.Context;
import android.os.FileObserver;
import android.os.SystemClock;
import java.io.File;
import java.util.HashSet;
import java.util.Set;

final class ReplayReadObservation {
    private static final String STORE = "openhalcyon-replay-observation";
    private static final String SUMMARY = "summary";
    private static Watch active;

    private ReplayReadObservation() {}

    static synchronized void arm(Context context, String original, String mounted) {
        stop();
        Context app = context.getApplicationContext();
        File cache = app.getExternalCacheDir();
        if (cache == null) return;
        active = new Watch(app, cache, original, mounted);
        active.save();
        active.startWatching();
    }

    static synchronized void stop() {
        if (active != null) {
            active.stopWatching();
            active = null;
        }
    }

    static String summary(Context context) {
        return context.getSharedPreferences(STORE, Context.MODE_PRIVATE).getString(SUMMARY, "");
    }

    @SuppressWarnings("deprecation")
    private static final class Watch extends FileObserver {
        private final Context context;
        private final String original;
        private final String mounted;
        private final long start = SystemClock.elapsedRealtime();
        private final Set<Integer> originalOpened = new HashSet<>();
        private final Set<Integer> mountedOpened = new HashSet<>();
        private final Set<Integer> originalRead = new HashSet<>();
        private final Set<Integer> mountedRead = new HashSet<>();
        private long firstOriginalOpen = -1;
        private long firstMountedOpen = -1;
        private long firstOriginalRead = -1;
        private long firstMountedRead = -1;

        Watch(Context context, File cache, String original, String mounted) {
            super(cache.getAbsolutePath(), OPEN | ACCESS | CLOSE_NOWRITE);
            this.context = context;
            this.original = original + ".";
            this.mounted = mounted + ".";
        }

        @Override public void onEvent(int event, String path) {
            if (path == null) return;
            synchronized (ReplayReadObservation.class) {
                if (active != this) return;
                boolean old = path.startsWith(original);
                if (!old && !path.startsWith(mounted)) return;
                String file = path.substring((old ? original : mounted).length());
                if (!file.matches("[0-9]{1,3}\\.vgr")) return;
                int index = Integer.parseInt(file.substring(0, file.length() - 4));
                long elapsed = SystemClock.elapsedRealtime() - start;
                if ((event & OPEN) != 0) {
                    if (!(old ? originalOpened : mountedOpened).add(index)) return;
                    if (old && firstOriginalOpen < 0) firstOriginalOpen = elapsed;
                    if (!old && firstMountedOpen < 0) firstMountedOpen = elapsed;
                } else if ((event & ACCESS) != 0) {
                    if (!(old ? originalRead : mountedRead).add(index)) return;
                    if (old && firstOriginalRead < 0) firstOriginalRead = elapsed;
                    if (!old && firstMountedRead < 0) firstMountedRead = elapsed;
                } else {
                    return;
                }
                save();
            }
        }

        void save() {
            String value = "Observed replay access since mounting:\n"
                    + describe("Original", originalOpened.size(), originalRead.size(), firstOriginalOpen, firstOriginalRead)
                    + "\n" + describe("Mounted", mountedOpened.size(), mountedRead.size(), firstMountedOpen, firstMountedRead)
                    + "\nNo event leaves playback source undetermined.";
            context.getSharedPreferences(STORE, Context.MODE_PRIVATE).edit().putString(SUMMARY, value).apply();
        }

        private String describe(String label, int opened, int read, long firstOpen, long firstRead) {
            return label + ": " + opened + " chunks opened, " + read + " chunks accessed"
                    + (firstOpen < 0 ? "" : "; first open +" + firstOpen + " ms")
                    + (firstRead < 0 ? "" : "; first access +" + firstRead + " ms") + ".";
        }
    }
}
