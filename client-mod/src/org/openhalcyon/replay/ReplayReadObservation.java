package org.openhalcyon.replay;

import android.content.Context;
import android.os.FileObserver;
import android.os.SystemClock;
import java.io.File;
import java.util.BitSet;

final class ReplayReadObservation {
    private static final String STORE = "openhalcyon-replay-observation";
    private static final String SUMMARY = "summary";
    private static Watch active;

    private ReplayReadObservation() {}

    static synchronized void arm(Context context, String nativePair, int chunkCount) {
        stop();
        Context app = context.getApplicationContext();
        File cache = app.getExternalCacheDir();
        if (cache == null) return;
        active = new Watch(app, cache, nativePair, chunkCount);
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

    static final class Counts {
        final String pair;
        final int opened;
        final int accessed;
        final boolean changed;

        Counts(String pair, int opened, int accessed, boolean changed) {
            this.pair = pair;
            this.opened = opened;
            this.accessed = accessed;
            this.changed = changed;
        }
    }

    static synchronized Counts counts() {
        return active == null ? new Counts(null, 0, 0, false)
                : new Counts(active.pair, active.opened.cardinality(), active.accessed.cardinality(), active.changed);
    }

    @SuppressWarnings("deprecation")
    private static final class Watch extends FileObserver {
        private static final int CHANGED = MODIFY | DELETE | MOVED_FROM | MOVED_TO | CREATE | CLOSE_WRITE;
        private final Context context;
        private final String prefix;
        private final String pair;
        private final int chunkCount;
        private final long start = SystemClock.elapsedRealtime();
        private final BitSet opened = new BitSet();
        private final BitSet accessed = new BitSet();
        private long firstOpen = -1;
        private long firstAccess = -1;
        private int firstOpenedChunk = -1;
        private int firstAccessedChunk = -1;
        private boolean changed;

        Watch(Context context, File cache, String nativePair, int chunkCount) {
            super(cache.getAbsolutePath(), OPEN | ACCESS | CLOSE_NOWRITE | CHANGED);
            this.context = context;
            this.pair = nativePair;
            this.prefix = nativePair + ".";
            this.chunkCount = chunkCount;
        }

        @Override public void onEvent(int event, String path) {
            if (path == null || !path.startsWith(prefix)) return;
            synchronized (ReplayReadObservation.class) {
                if (active != this || changed) return;
                String name = path.substring(prefix.length());
                if (!name.matches("(0|[1-9][0-9]{0,2})\\.vgr")) return;
                int index = Integer.parseInt(name.substring(0, name.length() - 4));
                if ((event & CHANGED) != 0) {
                    changed = true;
                } else if (index < chunkCount && (event & OPEN) != 0) {
                    if (opened.get(index)) return;
                    opened.set(index);
                    if (firstOpen < 0) {
                        firstOpen = SystemClock.elapsedRealtime() - start;
                        firstOpenedChunk = index;
                    }
                } else if (index < chunkCount && (event & ACCESS) != 0) {
                    if (accessed.get(index)) return;
                    accessed.set(index);
                    if (firstAccess < 0) {
                        firstAccess = SystemClock.elapsedRealtime() - start;
                        firstAccessedChunk = index;
                    }
                } else {
                    return;
                }
                save();
            }
        }

        void save() {
            String value = "Native filenames contained verified imported bytes at mount."
                    + "\n" + opened.cardinality() + " chunks opened, " + accessed.cardinality() + " accessed."
                    + (firstOpen < 0 ? "" : "\nFirst open chunk " + firstOpenedChunk + " at +" + firstOpen + " ms.")
                    + (firstAccess < 0 ? "" : "\nFirst access chunk " + firstAccessedChunk + " at +" + firstAccess + " ms.")
                    + (changed ? "\nFiles changed while observed. Later reads are unattributed." : "")
                    + "\nNo event leaves playback source undetermined.";
            context.getSharedPreferences(STORE, Context.MODE_PRIVATE).edit().putString(SUMMARY, value).apply();
        }
    }
}
