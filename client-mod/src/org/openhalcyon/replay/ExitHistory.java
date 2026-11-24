package org.openhalcyon.replay;

import android.app.ActivityManager;
import android.app.ApplicationExitInfo;
import android.content.Context;
import android.os.Build;
import android.os.Process;
import android.util.AtomicFile;
import android.util.Log;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.HashSet;
import java.util.Locale;
import java.util.Set;
import java.util.concurrent.atomic.AtomicBoolean;

final class ExitHistory {
    private static final AtomicBoolean STARTED = new AtomicBoolean();
    private static final AtomicBoolean GAME_REPORTED = new AtomicBoolean();
    private static final int HISTORY_LIMIT = 32;
    private static final int MAX_TRACE_BYTES = 4 * 1024 * 1024;
    private static final int SIGABRT = 6;
    private static final int SIGSEGV = 11;

    static void start(Context context, boolean gameResumed) {
        if (Build.VERSION.SDK_INT < 30) return;
        boolean history = STARTED.compareAndSet(false, true);
        boolean reporter = gameResumed && GAME_REPORTED.compareAndSet(false, true);
        if (!history && !reporter) return;
        Context app = context.getApplicationContext();
        new Thread(() -> {
            try {
                Process.setThreadPriority(Process.THREAD_PRIORITY_BACKGROUND);
                if (history) Api30.collect(app);
            } catch (IOException | JSONException | RuntimeException exception) {
                Log.w("OHExitHistory", "Could not write app exit evidence (" + exception.getClass().getSimpleName() + ")");
            }
            if (reporter) {
                try {
                    collectReporter(app);
                } catch (IOException | JSONException | RuntimeException exception) {
                    Log.w("OHExitHistory", "Could not write reporter state (" + exception.getClass().getSimpleName() + ")");
                }
            }
        }, "OHExitHistory").start();
    }

    private static File directory(Context context) throws IOException {
        File root = new File(context.getFilesDir(), "oh-exit-history");
        if (!root.isDirectory() && !root.mkdir() && !root.isDirectory()) {
            throw new IOException("Cannot create exit directory");
        }
        return root;
    }

    private static void collectReporter(Context context) throws IOException, JSONException {
        JSONObject state = new JSONObject();
        state.put("version", 1);
        state.put("package", context.getPackageName());
        state.put("pid", Process.myPid());
        state.put("captured_at_ms", System.currentTimeMillis());
        state.put("phase", "after_game_activity_resume");
        Object installed = JSONObject.NULL;
        try {
            Class<?> sdk = Class.forName("com.crittercism.app.CrittercismNDK", false, context.getClassLoader());
            Object value = sdk.getMethod("isNdkCrashReportingInstalled").invoke(null);
            if (value instanceof Boolean) installed = value;
        } catch (ReflectiveOperationException | LinkageError | SecurityException ignored) {
            // The public SDK observation is optional on this process.
        }
        state.put("crittercism_ndk_installed", installed);
        publish(new AtomicFile(new File(directory(context), "reporter-status.json")),
                state.toString(2).getBytes(StandardCharsets.UTF_8));
    }

    private static final class Api30 {
        static void collect(Context context) throws IOException, JSONException {
            String pkg = context.getPackageName();
            File root = directory(context);
            JSONObject summary = new JSONObject();
            JSONArray records = new JSONArray();
            summary.put("version", 1);
            summary.put("package", pkg);
            summary.put("api", Build.VERSION.SDK_INT);
            summary.put("collector_pid", Process.myPid());
            summary.put("captured_at_ms", System.currentTimeMillis());
            summary.put("query_status", "ok");
            summary.put("records", records);
            Set<String> retained = new HashSet<>();
            ActivityManager manager = context.getSystemService(ActivityManager.class);
            try {
                for (ApplicationExitInfo exit : manager.getHistoricalProcessExitReasons(pkg, 0, HISTORY_LIMIT)) {
                    String process = exit.getProcessName();
                    if (!pkg.equals(process) || exit.getRealUid() != Process.myUid()
                            || exit.getPid() <= 0 || exit.getTimestamp() <= 0) continue;
                    JSONObject record = new JSONObject();
                    record.put("pid", exit.getPid());
                    record.put("timestamp_ms", exit.getTimestamp());
                    record.put("process", process);
                    record.put("reason", exit.getReason());
                    record.put("status", exit.getStatus());
                    records.put(record);
                    record.put("trace_status", collectTrace(root, exit, record, retained));
                }
            } catch (RuntimeException exception) {
                summary.put("query_status", "query_error");
            }
            publish(new AtomicFile(new File(root, "summary.json")), summary.toString(2).getBytes(StandardCharsets.UTF_8));
            if ("ok".equals(summary.getString("query_status"))) {
                File[] files = root.listFiles();
                if (files != null) for (File file : files) {
                    String name = file.getName();
                    if (name.matches("exit-[0-9]+-[0-9]+\\.pb") && !retained.contains(name)) {
                        new AtomicFile(file).delete();
                    }
                }
            }
        }

        private static String collectTrace(File root, ApplicationExitInfo exit, JSONObject record,
                                           Set<String> retained) throws JSONException {
            boolean signaled = exit.getReason() == ApplicationExitInfo.REASON_SIGNALED
                    && (exit.getStatus() == SIGABRT || exit.getStatus() == SIGSEGV);
            if (exit.getReason() != ApplicationExitInfo.REASON_CRASH_NATIVE && !signaled) return "not_native_candidate";
            if (Build.VERSION.SDK_INT < 31) return "native_trace_api_unavailable";
            String name = "exit-" + exit.getPid() + "-" + exit.getTimestamp() + ".pb";
            AtomicFile destination = new AtomicFile(new File(root, name));
            try {
                byte[] bytes;
                boolean cached = destination.getBaseFile().isFile();
                try (InputStream input = cached ? destination.openRead() : exit.getTraceInputStream()) {
                    if (input == null) return "not_retained_by_android";
                    bytes = readBounded(input);
                    if (bytes == null) return "size_limit";
                }
                try {
                    if (!TombstoneIdentity.matches(bytes, exit.getProcessName(), exit.getPid(),
                            exit.getRealUid(), exit.getTimestamp(), signaled ? exit.getStatus() : 0)) {
                        return "identity_mismatch";
                    }
                } catch (IOException exception) {
                    return "unrecognized_trace";
                }
                if (!cached) publish(destination, bytes);
                retained.add(name);
                record.put("trace_file", name);
                record.put("trace_format", "android_debuggerd_tombstone_protobuf");
                record.put("trace_bytes", bytes.length);
                record.put("trace_sha256", sha256(bytes));
                return "saved";
            } catch (IOException | SecurityException exception) {
                return "trace_io_error";
            }
        }
    }

    private static byte[] readBounded(InputStream input) throws IOException {
        ByteArrayOutputStream output = new ByteArrayOutputStream();
        byte[] buffer = new byte[8192];
        int size;
        while ((size = input.read(buffer)) != -1) {
            if (size > MAX_TRACE_BYTES - output.size()) return null;
            output.write(buffer, 0, size);
        }
        return output.toByteArray();
    }

    private static String sha256(byte[] bytes) {
        try {
            StringBuilder output = new StringBuilder(64);
            for (byte value : MessageDigest.getInstance("SHA-256").digest(bytes)) {
                output.append(String.format(Locale.ROOT, "%02x", value & 255));
            }
            return output.toString();
        } catch (NoSuchAlgorithmException exception) {
            throw new AssertionError(exception);
        }
    }

    private static void publish(AtomicFile file, byte[] bytes) throws IOException {
        FileOutputStream output = file.startWrite();
        try {
            output.write(bytes);
            file.finishWrite(output);
        } catch (IOException | RuntimeException exception) {
            file.failWrite(output);
            throw exception;
        }
    }
}
