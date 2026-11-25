package org.openhalcyon.replay;

import android.app.Activity;
import android.content.Context;
import android.os.Process;
import android.util.AtomicFile;
import android.util.Log;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.*;
import java.lang.ref.WeakReference;
import java.nio.charset.StandardCharsets;
import java.security.DigestInputStream;
import java.security.MessageDigest;
import java.security.SecureRandom;
import java.util.ArrayDeque;
import java.util.concurrent.Callable;
import java.util.concurrent.ExecutionException;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

final class ReplayHttpApi {
    private static final String SHA = "[a-f0-9]{64}";
    private static final String UUID = "[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}";
    private static final Pattern BUNDLE = Pattern.compile("/v1/staged/(" + SHA + ")");
    private static final Pattern MOUNT = Pattern.compile("/v1/mount/(" + UUID + ")/(" + UUID + ")/(" + SHA + ")");
    private static final Pattern LOGS = Pattern.compile("/v1/logs(?:\\?after=([0-9]{1,18}))?");
    private static final int MAX_LOGS = 200;
    private static boolean started;
    private static volatile WeakReference<Activity> game = new WeakReference<>(null);
    private static final ArrayDeque<JSONObject> events = new ArrayDeque<>();
    private static long sequence;

    private final Context context;
    private final File files;
    private final PendingReplay pending;
    private final ReplaySelection selections;
    private ReplaySelection.NativeRecording mountedRecording;
    private String mountedSha;
    private boolean playbackRequested;

    private ReplayHttpApi(Context context) {
        this.context = context;
        files = context.getFilesDir();
        pending = new PendingReplay(files, GameReplayOverlay.atomicMove());
        selections = new ReplaySelection(context.getExternalCacheDir(), files, true, GameReplayOverlay.atomicMove());
    }

    static void gameResumed(Activity activity) {
        if (!ReplayHttpBuild.ENABLED) return;
        game = new WeakReference<>(activity);
        start(activity);
    }

    static synchronized void start(Context owner) {
        if (!ReplayHttpBuild.ENABLED || started) return;
        started = true;
        Context app = owner.getApplicationContext();
        new Thread(() -> {
            try {
                Process.setThreadPriority(Process.THREAD_PRIORITY_BACKGROUND);
                ReplayHttpApi api = new ReplayHttpApi(app);
                try (ReplayHttpServer server = new ReplayHttpServer(ReplayHttpServer.PORT, api.token(), api::handle)) {
                    api.clearInterruptedUploads();
                    log("api_started");
                    server.serve();
                }
            } catch (Exception failure) {
                Log.w("OpenHalcyonReplay", "Local replay API stopped (" + failure.getClass().getSimpleName() + ")");
            } finally {
                synchronized (ReplayHttpApi.class) { started = false; }
            }
        }, "OHReplayHttp").start();
    }

    private void clearInterruptedUploads() {
        File[] uploads = files.listFiles((directory, name) -> name.matches("oh-replay-upload-[0-9]+\\.tmp"));
        if (uploads != null) {
            for (File upload : uploads) {
                if (!upload.delete()) log("interrupted_upload_retained");
            }
        }
    }

    static synchronized void log(String event) {
        if (!ReplayHttpBuild.ENABLED) return;
        try {
            JSONObject row = new JSONObject().put("sequence", ++sequence)
                    .put("time_ms", System.currentTimeMillis()).put("event", event);
            if (events.size() == MAX_LOGS) events.removeFirst();
            events.addLast(row);
        } catch (org.json.JSONException impossible) {
            throw new IllegalArgumentException(impossible);
        }
    }

    private static synchronized JSONObject logs(long after) throws Exception {
        JSONArray rows = new JSONArray();
        long oldest = events.isEmpty() ? sequence + 1 : events.getFirst().getLong("sequence");
        for (JSONObject row : events) if (row.getLong("sequence") > after) rows.put(row);
        return new JSONObject().put("pid", Process.myPid()).put("oldest", oldest)
                .put("next", sequence).put("events", rows);
    }

    private String token() throws IOException {
        AtomicFile token = new AtomicFile(new File(files, "openhalcyon-http-token"));
        if (token.getBaseFile().isFile()) {
            if (token.getBaseFile().length() > 65) throw new IOException("Invalid private API credential");
            String existing = new String(token.readFully(), StandardCharsets.US_ASCII).trim();
            if (!existing.matches(SHA)) throw new IOException("Invalid private API credential");
            return existing;
        }
        byte[] random = new byte[32];
        new SecureRandom().nextBytes(random);
        String generated = hex(random);
        FileOutputStream stream = token.startWrite();
        try {
            stream.write((generated + "\n").getBytes(StandardCharsets.US_ASCII));
            token.finishWrite(stream);
        } catch (IOException failure) {
            token.failWrite(stream);
            throw failure;
        }
        return generated;
    }

    private ReplayHttpServer.Response handle(ReplayHttpServer.Request request) throws Exception {
        String path = request.path;
        String method = request.method;
        Matcher bundle = BUNDLE.matcher(path);
        if (bundle.matches()) {
            String sha = bundle.group(1);
            if (method.equals("PUT")) return json(upload(request, sha));
            if (method.equals("GET")) return onReplayIo(() -> download(sha));
        }
        Matcher mount = MOUNT.matcher(path);
        if (method.equals("POST") && mount.matches()) {
            return json(onReplayIo(() -> mount(mount.group(1), mount.group(2), mount.group(3))));
        }
        if (method.equals("GET")) {
            Matcher page = LOGS.matcher(path);
            if (page.matches()) return json(logs(page.group(1) == null ? 0 : Long.parseLong(page.group(1))));
            switch (path) {
                case "/v1/state": return json(onReplayIo(this::state));
                case "/v1/recordings": return json(onReplayIo(this::recordings));
                case "/v1/playback/state": return json(onReplayIo(this::screen));
                case "/v1/exit-history": return diagnostic("summary.json");
                case "/v1/reporter-status": return diagnostic("reporter-status.json");
                default: break;
            }
        }
        if (method.equals("DELETE") && path.equals("/v1/staged")) {
            return json(onReplayIo(() -> {
                requireNoMount();
                pending.cancel();
                log("stage_cancelled");
                refresh();
                return state();
            }));
        }
        if (method.equals("POST") && path.equals("/v1/playback/play")) return json(onReplayIo(this::play));
        if (method.equals("POST") && path.equals("/v1/restore")) return json(onReplayIo(this::restore));
        throw problem(404, "route_not_found");
    }

    private JSONObject upload(ReplayHttpServer.Request request, String sha) throws Exception {
        File temporary = File.createTempFile("oh-replay-upload-", ".tmp", files);
        try {
            MessageDigest digest = MessageDigest.getInstance("SHA-256");
            try (FileOutputStream output = new FileOutputStream(temporary)) {
                ReplayBundle.copyBounded(new DigestInputStream(request.body, digest), output, ReplayBundle.MAX_BYTES);
                if (temporary.length() != request.length || !sha.equals(hex(digest.digest()))) {
                    throw problem(422, "archive_sha_mismatch");
                }
                output.getFD().sync();
            }
            return onReplayIo(() -> {
                requireNoMount();
                if (pending.exists() && sha.equals(digest(pending.file()))) return details(pending.stagedBundle(), sha);
                ReplayBundle replay;
                try { replay = pending.publish(temporary); }
                catch (Exception validation) { throw problem(422, "invalid_replay_archive"); }
                log("archive_staged");
                refresh();
                return details(replay, sha);
            });
        } finally {
            temporary.delete();
        }
    }

    private ReplayHttpServer.Response download(String sha) throws Exception {
        if (!pending.exists() || !sha.equals(digest(pending.file()))) throw problem(404, "archive_not_found");
        return new ReplayHttpServer.Response(200, "application/zip", pending.file().length(),
                new FileInputStream(pending.file()));
    }

    private ReplayHttpServer.Response diagnostic(String file) throws Exception {
        AtomicFile path = new AtomicFile(new File(new File(files, "oh-exit-history"), file));
        if (!path.getBaseFile().isFile()) throw problem(404, "diagnostic_not_available");
        byte[] data = path.readFully();
        return new ReplayHttpServer.Response(200, "application/json", data.length, new ByteArrayInputStream(data));
    }

    private JSONObject recordings() throws Exception {
        requireNoMount(); // Reading the native cache while observing playback would contaminate the evidence.
        JSONArray rows = new JSONArray();
        try {
            ReplaySelection.Discovery found = selections.discover();
            ReplaySelection.NativeRecording current;
            try { current = selections.current(found); }
            catch (IOException ambiguous) { current = null; }
            for (ReplaySelection.NativeRecording item : found.recordings) {
                rows.put(new JSONObject().put("session_uuid", item.session()).put("carrier_uuid", item.pair.substring(37))
                        .put("modified_ms", item.lastModified).put("current", item == current));
            }
        } catch (IOException unavailable) { throw problem(409, "native_recordings_unavailable"); }
        return new JSONObject().put("recordings", rows);
    }

    private JSONObject mount(String session, String carrier, String sha) throws Exception {
        Activity activity = requireForeground();
        if (mountedRecording != null && (session + "-" + carrier).equals(mountedRecording.pair) && sha.equals(mountedSha)
                && GameReplayOverlay.originalNameSwap(activity).active()) {
            return details(pending.stagedBundle(), sha).put("mounted", true).put("carrier_uuid", carrier);
        }
        requireNoMount();
        if (!pending.exists() || !sha.equals(digest(pending.file()))) throw problem(409, "staged_archive_changed");
        ReplaySelection.NativeRecording recording;
        try { recording = selections.current(selections.discover()); }
        catch (IOException unavailable) { throw problem(409, "current_finished_recording_unavailable"); }
        if (!recording.pair.equals(session + "-" + carrier)) throw problem(409, "carrier_not_current");
        if (NativeReplayAction.settlement(activity, false) != ReplaySettlement.Screen.CARRIER_SETTLEMENT) {
            throw problem(409, "native_settlement_not_verified");
        }
        ReplayBundle archive;
        try { archive = pending.mount(GameReplayOverlay.originalNameSwap(activity), recording); }
        catch (Exception failure) {
            log("mount_failed_check_recovery");
            throw problem(409, "mount_rejected_check_recovery");
        }
        mountedRecording = recording;
        mountedSha = sha;
        playbackRequested = false;
        try { ReplayReadObservation.arm(context, recording.pair, archive.chunks.size()); }
        catch (RuntimeException observationFailure) { log("native_observation_unavailable"); }
        log("archive_mounted");
        refresh();
        return details(archive, sha).put("mounted", true).put("carrier_uuid", carrier);
    }

    private JSONObject play() throws Exception {
        Activity activity = requireForeground();
        if (mountedRecording == null || !GameReplayOverlay.originalNameSwap(activity).active()) {
            throw problem(409, "no_http_mount");
        }
        if (!playbackRequested) {
            try {
                if (!selections.stillSelected(mountedRecording)) throw problem(409, "carrier_not_current");
            } catch (IOException unavailable) {
                throw problem(409, "carrier_not_current");
            }
            if (NativeReplayAction.settlement(activity, true) != ReplaySettlement.Screen.CARRIER_SETTLEMENT) {
                throw problem(409, "native_play_not_dispatched");
            }
            playbackRequested = true;
            log("native_play_dispatched");
        }
        return playbackState(new JSONObject());
    }

    private JSONObject playbackState(JSONObject state) throws Exception {
        ReplayReadObservation.Counts reads = ReplayReadObservation.counts();
        boolean matching = mountedRecording != null && mountedRecording.pair.equals(reads.pair);
        int opened = matching ? reads.opened : 0;
        int accessed = matching ? reads.accessed : 0;
        return state.put("playback_requested", playbackRequested)
                .put("native_reads_observed", opened > 0 || accessed > 0)
                .put("native_chunks_opened", opened).put("native_chunks_accessed", accessed)
                .put("native_observation_changed", matching && reads.changed);
    }

    private JSONObject restore() throws Exception {
        Activity activity = requireForeground();
        ReplayNameSwap swap = GameReplayOverlay.originalNameSwap(activity);
        if (!swap.active()) return new JSONObject().put("mounted", false);
        ReplaySettlement.Screen current = NativeReplayAction.settlement(activity, false);
        if (current == ReplaySettlement.Screen.UNKNOWN
                || (playbackRequested && current != ReplaySettlement.Screen.REPLAY_SETTLEMENT)) {
            throw problem(409, "native_settlement_not_verified");
        }
        ReplayReadObservation.Counts reads = ReplayReadObservation.counts();
        if (playbackRequested && (mountedRecording == null || !mountedRecording.pair.equals(reads.pair)
                || reads.changed || (reads.opened == 0 && reads.accessed == 0))) {
            throw problem(409, "native_completion_not_verified");
        }
        ReplayReadObservation.stop();
        boolean released;
        try { released = swap.restore(); }
        catch (Exception conflict) {
            log("restore_needs_review");
            throw problem(409, "restore_needs_review");
        }
        mountedRecording = null;
        mountedSha = null;
        playbackRequested = false;
        log("original_recording_restored");
        refresh();
        return new JSONObject().put("mounted", false).put("backup_retained", !released);
    }

    private JSONObject screen() throws Exception {
        Activity activity = foreground();
        ReplaySettlement.Screen current = activity == null ? ReplaySettlement.Screen.UNKNOWN
                : NativeReplayAction.settlement(activity, false);
        return playbackState(new JSONObject().put("scene", current.name().toLowerCase(java.util.Locale.ROOT)));
    }

    private JSONObject state() throws Exception {
        ReplayBundle archive = pending.stagedBundle();
        return playbackState(new JSONObject().put("version", 1).put("pid", Process.myPid())
                .put("foreground", foreground() != null)
                .put("staged", archive == null ? JSONObject.NULL : details(archive, digest(pending.file())))
                .put("mounted", ReplayNameSwap.activeIn(files))
                .put("observation", ReplayReadObservation.summary(context)));
    }

    private void requireNoMount() throws ReplayHttpServer.Problem {
        if (ReplayNameSwap.activeIn(files) || selections.hasSelection()) {
            throw problem(409, "restore_original_first");
        }
    }

    private static Activity foreground() {
        Activity activity = game.get();
        return NativeReplayAction.foreground(activity) ? activity : null;
    }

    private static Activity requireForeground() throws ReplayHttpServer.Problem {
        Activity activity = foreground();
        if (activity == null) throw problem(409, "game_not_foreground");
        return activity;
    }

    private static void refresh() {
        Activity activity = game.get();
        if (activity != null) activity.runOnUiThread(() -> {
            if (!activity.isDestroyed() && !activity.isFinishing()) GameReplayOverlay.refresh(activity);
        });
    }

    private static JSONObject details(ReplayBundle archive, String sha) throws Exception {
        return new JSONObject().put("sha256", sha).put("match_uuid", archive.matchUuid)
                .put("terminal_tick", archive.terminalTick).put("chunks", archive.chunks.size());
    }

    private static ReplayHttpServer.Response json(JSONObject data) {
        return ReplayHttpServer.Response.json(200, data.toString());
    }

    private static ReplayHttpServer.Problem problem(int status, String code) {
        return new ReplayHttpServer.Problem(status, code);
    }

    private static <T> T onReplayIo(Callable<T> action) throws Exception {
        try { return PendingReplay.IO.submit(action).get(); }
        catch (ExecutionException failed) {
            if (failed.getCause() instanceof Exception) throw (Exception) failed.getCause();
            throw failed;
        }
    }

    private static String digest(File path) throws Exception {
        MessageDigest hash = MessageDigest.getInstance("SHA-256");
        try (InputStream stream = new FileInputStream(path)) {
            byte[] bytes = new byte[8192];
            int count;
            while ((count = stream.read(bytes)) != -1) hash.update(bytes, 0, count);
        }
        return hex(hash.digest());
    }

    private static String hex(byte[] bytes) {
        StringBuilder result = new StringBuilder(bytes.length * 2);
        for (byte value : bytes) {
            result.append(Character.forDigit((value & 255) >>> 4, 16));
            result.append(Character.forDigit(value & 15, 16));
        }
        return result.toString();
    }
}
