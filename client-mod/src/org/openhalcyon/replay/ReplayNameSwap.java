package org.openhalcyon.replay;

import java.io.*;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.util.*;
import java.util.zip.ZipFile;

final class ReplayNameSwap {
    private static final String JOURNAL = "openhalcyon-original-name-transaction";
    private static final int VERSION = 1;
    private static final long MAX_ORIGINAL_BYTES = 128L * 1024 * 1024;
    private static final String UUID = "[a-f0-9]{8}(-[a-f0-9]{4}){3}-[a-f0-9]{12}";
    private final File cache;
    private final File files;
    private final File journal;
    private final ReplaySelection.AtomicMove rename;
    private final DirectorySync sync;

    interface DirectorySync {
        void sync(File directory) throws Exception;
    }

    static final class DirectorySyncUnavailable extends IOException {
        DirectorySyncUnavailable(Throwable cause) { super(cause); }
    }

    ReplayNameSwap(File cache, File files, ReplaySelection.AtomicMove rename, DirectorySync sync) {
        this.cache = cache;
        this.files = files;
        this.journal = new File(files, JOURNAL);
        this.rename = rename;
        this.sync = sync;
    }

    boolean active() { return journal.isFile(); }

    void mount(ZipFile archive, ReplayBundle bundle, ReplaySelection.NativeRecording recording) throws Exception {
        ReplayBundle.require(!active(), "Restore the original replay before mounting another.");
        State state = new State();
        state.selector = recording.selector;
        state.pair = recording.pair;
        state.selectorBytes = recording.contents.clone();
        assertSelector(state);
        int originalCount = originalChunkCount(state.pair);
        int targetCount = bundle.chunks.size();
        state.original = new String[originalCount];
        state.mounted = new String[targetCount];

        File backup = File.createTempFile("oh-replay-backup-", ".dir", files);
        ReplayBundle.require(backup.delete() && backup.mkdir(), "Could not create a private replay backup.");
        state.backupName = backup.getName();
        try {
            long copied = 0;
            for (int index = 0; index < originalCount; index++) {
                File original = nativeChunk(state, index);
                long size = original.length();
                ReplayBundle.require(size > 0 && size <= MAX_ORIGINAL_BYTES - copied,
                        "The original recording is incomplete or too large.");
                try (InputStream input = new FileInputStream(original)) {
                    write(input, backupChunk(state, index), size);
                }
                ReplayBundle.require(backupChunk(state, index).length() == size, "Original replay changed during backup.");
                state.original[index] = digest(backupChunk(state, index));
                ReplayBundle.require(state.original[index].equals(digest(original)), "Original replay changed during backup.");
                copied += size;
            }
            for (int index = 0; index < targetCount; index++) state.mounted[index] = bundle.chunks.get(index).sha;
            verifyInventory(state, false);
            sync.sync(backup);
            persist(state);
            sync.sync(files);
            for (int index = 0; index < state.width(); index++) {
                assertSelector(state);
                File path = nativeChunk(state, index);
                ReplayBundle.require(Objects.equals(digest(path), at(state.original, index)), "The game changed a replay chunk.");
                if (index < targetCount) {
                    ReplayBundle.Chunk chunk = bundle.chunks.get(index);
                    try (InputStream input = archive.getInputStream(archive.getEntry(chunk.name))) {
                        replace(input, path, chunk.size, chunk.sha);
                    }
                } else {
                    ReplayBundle.require(path.delete(), "Could not hide an original surplus chunk.");
                }
            }
            assertSelector(state);
            for (int index = 0; index < state.width(); index++) {
                ReplayBundle.require(Objects.equals(digest(nativeChunk(state, index)), at(state.mounted, index)),
                        "Mounted recording verification failed.");
            }
        } catch (Exception failure) {
            if (!active()) removeBackup(state);
            throw failure;
        }
    }

    boolean restore() throws Exception {
        State state = load();
        assertSelector(state);
        verifyInventory(state, true);
        for (int index = 0; index < state.width(); index++) {
            assertSelector(state);
            File path = nativeChunk(state, index);
            String original = at(state.original, index);
            String current = digest(path);
            if (Objects.equals(current, original)) continue;
            ReplayBundle.require(Objects.equals(current, at(state.mounted, index)),
                    "A native recording changed. Its files and the original backup were kept.");
            if (original == null) {
                ReplayBundle.require(path.delete(), "Could not remove an imported surplus chunk.");
            } else {
                File backup = backupChunk(state, index);
                try (InputStream input = new FileInputStream(backup)) {
                    replace(input, path, backup.length(), original);
                }
            }
        }
        verifyInventory(state, false);
        try {
            sync.sync(cache);
        } catch (DirectorySyncUnavailable ignored) {
            // External cache may not support directory fsync. Keep both the private original
            // bytes and their recovery index without blocking subsequent replay use.
            File backup = new File(files, state.backupName);
            rename.replace(journal, new File(backup, "recovery-record"));
            sync.sync(backup);
            sync.sync(files);
            return false;
        }
        ReplayBundle.require(journal.delete(), "Could not clear the completed recovery record.");
        sync.sync(files);
        removeBackup(state);
        return true;
    }

    private void verifyInventory(State state, boolean allowMounted) throws Exception {
        assertSelector(state);
        String[] names = cache.list((directory, name) -> name.startsWith(state.pair + ".") && name.endsWith(".vgr"));
        ReplayBundle.require(names != null, "The game cache is unavailable.");
        for (String name : names) {
            String index = name.substring(state.pair.length() + 1, name.length() - 4);
            ReplayBundle.require(index.matches("0|[1-9][0-9]{0,2}") && Integer.parseInt(index) < state.width(),
                    "The game added replay chunks. Its files and the original backup were kept.");
        }
        for (int index = 0; index < state.width(); index++) {
            String original = at(state.original, index);
            if (original != null) {
                ReplayBundle.require(original.equals(digest(backupChunk(state, index))), "Original backup verification failed.");
            }
            String current = digest(nativeChunk(state, index));
            ReplayBundle.require(Objects.equals(current, original) || (allowMounted && Objects.equals(current, at(state.mounted, index))),
                    "A native recording changed. Its files and the original backup were kept.");
        }
    }

    private void assertSelector(State state) throws IOException {
        ReplayBundle.require(cache != null && cache.isDirectory(), "The game cache is unavailable. The original backup was kept.");
        File selector = new File(cache, state.selector);
        ReplayBundle.require(selector.isFile(), "The game changed its recording selection. The original backup was kept.");
        try (InputStream input = new FileInputStream(selector)) {
            ByteArrayOutputStream bytes = new ByteArrayOutputStream();
            ReplayBundle.copyBounded(input, bytes, 512);
            ReplayBundle.require(Arrays.equals(state.selectorBytes, bytes.toByteArray()),
                    "The game changed its recording selection. The original backup was kept.");
        }
    }

    private int originalChunkCount(String pair) throws IOException {
        String[] names = cache.list((directory, name) -> name.startsWith(pair + ".") && name.endsWith(".vgr"));
        ReplayBundle.require(names != null && names.length > 0 && names.length <= ReplayBundle.MAX_CHUNKS,
                "Original replay chunk count is invalid.");
        for (int index = 0; index < names.length; index++) {
            ReplayBundle.require(new File(cache, pair + "." + index + ".vgr").isFile(), "Original replay chunks are not contiguous.");
        }
        return names.length;
    }

    private static String at(String[] hashes, int index) { return index < hashes.length ? hashes[index] : null; }

    private File nativeChunk(State state, int index) { return new File(cache, state.pair + "." + index + ".vgr"); }

    private File backupChunk(State state, int index) { return new File(new File(files, state.backupName), index + ".vgr"); }

    private void removeBackup(State state) {
        for (int index = 0; index < state.original.length; index++) backupChunk(state, index).delete();
        new File(files, state.backupName).delete();
    }

    private void replace(InputStream input, File path, long size, String expected) throws Exception {
        File temp = File.createTempFile("oh-replay-transfer-", ".tmp", cache);
        try {
            write(input, temp, size);
            ReplayBundle.require(temp.length() == size && expected.equals(digest(temp)), "Replay chunk did not match its hash.");
            rename.replace(temp, path);
        } finally {
            temp.delete();
        }
    }

    private static void write(InputStream input, File path, long size) throws IOException {
        try (FileOutputStream output = new FileOutputStream(path)) {
            ReplayBundle.copyBounded(input, output, size);
            output.getFD().sync();
        }
    }

    private static String digest(File file) throws Exception {
        if (!file.exists()) return null;
        ReplayBundle.require(file.isFile() && file.length() <= MAX_ORIGINAL_BYTES, "Unexpected replay cache entry.");
        MessageDigest hash = MessageDigest.getInstance("SHA-256");
        try (InputStream input = new FileInputStream(file)) {
            byte[] bytes = new byte[8192];
            int count;
            while ((count = input.read(bytes)) != -1) hash.update(bytes, 0, count);
        }
        return ReplayBundle.hex(hash.digest());
    }

    private static final class State {
        String pair;
        String selector;
        byte[] selectorBytes;
        String backupName;
        String[] original;
        String[] mounted;
        int width() { return Math.max(original.length, mounted.length); }
    }

    private void persist(State state) throws Exception {
        File temp = File.createTempFile("oh-replay-journal-", ".tmp", files);
        try {
            try (FileOutputStream output = new FileOutputStream(temp); DataOutputStream out = new DataOutputStream(output)) {
                out.writeInt(VERSION);
                out.writeUTF(state.pair);
                out.writeUTF(state.selector);
                out.writeUTF(state.backupName);
                out.writeInt(state.selectorBytes.length);
                out.write(state.selectorBytes);
                writeHashes(out, state.original);
                writeHashes(out, state.mounted);
                out.flush();
                output.getFD().sync();
            }
            rename.replace(temp, journal);
        } finally {
            temp.delete();
        }
    }

    private State load() throws IOException {
        try (DataInputStream in = new DataInputStream(new FileInputStream(journal))) {
            State state = new State();
            ReplayBundle.require(in.readInt() == VERSION, "Unsupported recovery record.");
            state.pair = in.readUTF();
            state.selector = in.readUTF();
            state.backupName = in.readUTF();
            ReplayBundle.require(state.pair.matches(UUID + "-" + UUID)
                    && (state.selector.equals("replayManifest.txt")
                    || state.selector.equals("replayManifest-" + state.pair.substring(0, 36) + ".txt"))
                    && state.backupName.matches("oh-replay-backup-[0-9]+\\.dir"), "Invalid recovery record.");
            int length = in.readInt();
            ReplayBundle.require(length >= 73 && length <= 75, "Invalid recovery selector bytes.");
            state.selectorBytes = new byte[length];
            in.readFully(state.selectorBytes);
            ReplayBundle.require(new String(state.selectorBytes, StandardCharsets.US_ASCII).trim().equals(state.pair),
                    "Recovery selector identity does not match.");
            state.original = readHashes(in);
            state.mounted = readHashes(in);
            ReplayBundle.require(in.read() == -1, "Unexpected recovery record data.");
            return state;
        }
    }

    private static void writeHashes(DataOutputStream out, String[] hashes) throws IOException {
        out.writeInt(hashes.length);
        for (String hash : hashes) out.writeUTF(hash);
    }

    private static String[] readHashes(DataInputStream in) throws IOException {
        int length = in.readInt();
        ReplayBundle.require(length > 0 && length <= ReplayBundle.MAX_CHUNKS, "Invalid recovery chunk count.");
        String[] hashes = new String[length];
        for (int index = 0; index < length; index++) {
            hashes[index] = in.readUTF();
            ReplayBundle.require(hashes[index].matches("[a-f0-9]{64}"), "Invalid recovery chunk hash.");
        }
        return hashes;
    }
}
