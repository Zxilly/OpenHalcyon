package org.openhalcyon.replay;

import java.io.*;
import java.nio.charset.StandardCharsets;
import java.util.TreeMap;
import java.util.regex.Pattern;
import java.util.zip.ZipFile;

final class ReplaySelection {
    private static final String SELECTOR = "replayManifest.txt";
    private static final String NAMED_PREFIX = "replayManifest-";
    private static final String NAMED_SUFFIX = ".txt";
    private static final String UUID = "[a-f0-9]{8}(-[a-f0-9]{4}){3}-[a-f0-9]{12}";
    private static final String PAIR = UUID + "-" + UUID;
    private static final Pattern NAMED_SELECTOR = Pattern.compile(NAMED_PREFIX + UUID + "\\.txt");
    private final File cache;
    private final File journal;
    private final boolean nativeSelectorVerified;
    private final AtomicMove rename;

    interface AtomicMove {
        void replace(File source, File destination) throws Exception;
    }

    ReplaySelection(File cache, File privateFiles, boolean nativeSelectorVerified, AtomicMove rename) {
        this.cache = cache;
        this.nativeSelectorVerified = nativeSelectorVerified;
        this.rename = rename;
        this.journal = new File(privateFiles, "openhalcyon-replay-selection");
    }

    boolean hasSelection() {
        return journal.isFile();
    }

    static final class NativeRecording {
        final String selector;
        final String pair;
        final byte[] contents;
        final long lastModified;

        NativeRecording(String selector, String pair, byte[] contents, long lastModified) {
            this.selector = selector;
            this.pair = pair;
            this.contents = contents;
            this.lastModified = lastModified;
        }

        String session() {
            return pair.substring(0, 36);
        }

        String label() {
            String identity = selector.equals(SELECTOR) ? "current alias" : "session " + selector.substring(NAMED_PREFIX.length(), NAMED_PREFIX.length() + 8);
            String date = new java.text.SimpleDateFormat("MMM d HH:mm", java.util.Locale.getDefault())
                    .format(new java.util.Date(lastModified));
            return pair.substring(0, 8) + " / " + pair.substring(37, 45) + " · " + identity + " · " + date;
        }
    }

    static final class Discovery {
        final java.util.List<NativeRecording> recordings = new java.util.ArrayList<>();
        int badFormat;
        int incomplete;
        int candidates;
        int unconfirmedAlias;
    }

    Discovery discover() throws IOException {
        ReplayBundle.require(cache != null && cache.isDirectory(), "Game replay cache is unavailable.");
        String[] names = cache.list((directory, name) -> selectorName(name));
        ReplayBundle.require(names != null, "Game replay cache is unreadable.");
        ReplayBundle.require(names.length <= 128, "Game cache has too many replay manifest candidates.");
        java.util.Arrays.sort(names);
        Discovery result = new Discovery();
        result.candidates = names.length;
        for (String name : names) {
            File path = new File(cache, name);
            byte[] contents;
            String pair;
            try {
                contents = readSmall(path);
                pair = stem(contents);
                if (!name.equals(SELECTOR)) {
                    String identity = name.substring(NAMED_PREFIX.length(), name.length() - NAMED_SUFFIX.length());
                    ReplayBundle.require(pair.substring(0, 36).equals(identity),
                            "Session name does not identify this recording.");
                }
            } catch (IOException invalid) {
                result.badFormat++;
                continue;
            }
            if (name.equals(SELECTOR) && !matchingNamedSelector(pair, contents)) {
                result.unconfirmedAlias++;
                continue;
            }
            try {
                assertCompletedNativeRecording(pair);
            } catch (IOException invalid) {
                result.incomplete++;
                continue;
            }
            result.recordings.add(new NativeRecording(name, pair, contents, path.lastModified()));
        }
        return result;
    }

    NativeRecording current(Discovery discovery) throws IOException {
        if (new File(cache, SELECTOR).exists()) {
            String pair = stem(readSmall(new File(cache, SELECTOR)));
            for (NativeRecording recording : discovery.recordings) {
                if (recording.selector.equals(SELECTOR) && recording.pair.equals(pair)) return recording;
            }
        } else if (discovery.recordings.size() == 1) {
            return discovery.recordings.get(0);
        }
        throw new IOException("The game has no unique verified current finished recording.");
    }

    boolean stillSelected(NativeRecording recording) throws IOException {
        File alias = new File(cache, SELECTOR);
        if (alias.exists() && !java.util.Arrays.equals(readSmall(alias), recording.contents)) return false;
        byte[] latest = readSmall(new File(cache, recording.selector));
        return java.util.Arrays.equals(latest, recording.contents);
    }

    private boolean matchingNamedSelector(String pair, byte[] content) {
        File named = new File(cache, NAMED_PREFIX + pair.substring(0, 36) + NAMED_SUFFIX);
        try {
            return java.util.Arrays.equals(readSmall(named), content);
        } catch (IOException missing) {
            return false;
        }
    }

    private static boolean selectorName(String name) {
        return name.equals(SELECTOR) || NAMED_SELECTOR.matcher(name).matches();
    }

    void select(ZipFile zip, ReplayBundle bundle, NativeRecording selected) throws Exception {
        ReplayBundle.require(nativeSelectorVerified, "This game build has no verified replay selector.");
        ReplayBundle.require(cache != null && cache.isDirectory(), "Game replay cache is unavailable.");
        ReplayBundle.require(!hasSelection(), "Restore the previous recording before selecting another.");
        ReplayBundle.require(selected != null && selectorName(selected.selector), "Choose a native recording first.");
        File selector = new File(cache, selected.selector);
        byte[] original = readSmall(selector);
        String oldStem = stem(original);
        ReplayBundle.require(java.util.Arrays.equals(original, selected.contents) && oldStem.equals(selected.pair),
                "The game selected a different recording. Check its results screen again.");
        if (selected.selector.equals(SELECTOR)) {
            ReplayBundle.require(matchingNamedSelector(oldStem, original), "This cache alias has no confirmed native session.");
        }
        assertCompletedNativeRecording(oldStem);
        String importedPair = selected.session() + "-" + bundle.matchUuid;
        ReplayBundle.require(!oldStem.equals(importedPair), "This recording is already selected.");
        verifyImportedPair(bundle, importedPair);
        for (ReplayBundle.Chunk chunk : bundle.chunks) {
            File destination = new File(cache, importedPair + "." + chunk.name);
            if (!destination.exists()) publishChunk(zip, chunk, destination);
        }
        byte[] replacement = replacement(importedPair, original);
        ByteArrayOutputStream state = new ByteArrayOutputStream();
        state.write(selected.selector.getBytes(StandardCharsets.US_ASCII));
        state.write(0);
        state.write(replacement);
        state.write(0);
        state.write(original);
        atomicReplace(journal, state.toByteArray());
        ReplayBundle.require(java.util.Arrays.equals(original, readSmall(selector)),
                "Game changed the replay selection. Restore the pending selection before trying again.");
        atomicReplace(selector, replacement);
    }

    private void verifyImportedPair(ReplayBundle bundle, String importedPair) throws Exception {
        String prefix = importedPair + ".";
        File[] existing = cache.listFiles((directory, name) -> name.startsWith(prefix));
        ReplayBundle.require(existing != null, "Game replay cache is unreadable.");
        java.util.Map<String, ReplayBundle.Chunk> expected = new java.util.HashMap<>();
        for (ReplayBundle.Chunk chunk : bundle.chunks) expected.put(chunk.name, chunk);
        for (File file : existing) {
            ReplayBundle.Chunk chunk = expected.get(file.getName().substring(prefix.length()));
            ReplayBundle.require(chunk != null && matchesChunk(file, chunk),
                    "This recording pair contains a different or incomplete chunk.");
        }
    }

    private void publishChunk(ZipFile zip, ReplayBundle.Chunk chunk, File destination) throws Exception {
        // A process interruption can leave an unreferenced temporary file or a verified
        // immutable chunk. It cannot expose a partially written numbered chunk.
        File temp = File.createTempFile("openhalcyon-", ".tmp", cache);
        try {
            try (InputStream input = zip.getInputStream(zip.getEntry(chunk.name));
                 FileOutputStream output = new FileOutputStream(temp)) {
                ReplayBundle.copyBounded(input, output, chunk.size);
                output.getFD().sync();
            }
            ReplayBundle.require(matchesChunk(temp, chunk), "Replay chunk changed after verification.");
            if (destination.exists()) {
                ReplayBundle.require(matchesChunk(destination, chunk), "Replay chunk already exists with different contents.");
            } else {
                rename.replace(temp, destination);
            }
        } finally {
            temp.delete();
        }
    }

    private static boolean matchesChunk(File file, ReplayBundle.Chunk chunk) throws Exception {
        if (!file.isFile() || file.length() != chunk.size) return false;
        java.security.MessageDigest digest = java.security.MessageDigest.getInstance("SHA-256");
        try (InputStream input = new FileInputStream(file)) {
            byte[] buffer = new byte[8192];
            int read;
            while ((read = input.read(buffer)) != -1) digest.update(buffer, 0, read);
        }
        return ReplayBundle.hex(digest.digest()).equals(chunk.sha);
    }

    enum RestoreOutcome { RESTORED, GAME_SELECTION_CHANGED, RECORDING_RECLAIMED }

    RestoreOutcome restore() throws Exception {
        byte[] state = readSmall(journal);
        int filenameEnd = separator(state, 0);
        int split = separator(state, filenameEnd + 1);
        String name = new String(state, 0, filenameEnd, StandardCharsets.US_ASCII);
        ReplayBundle.require(selectorName(name) && split < state.length - 1, "Invalid saved replay selection.");
        byte[] selected = java.util.Arrays.copyOfRange(state, filenameEnd + 1, split);
        byte[] original = java.util.Arrays.copyOfRange(state, split + 1, state.length);
        String prior = stem(original);
        stem(selected);
        File selector = cache == null ? null : new File(cache, name);
        RestoreOutcome outcome = RestoreOutcome.RECORDING_RECLAIMED;
        if (selector != null && selector.isFile()) {
            byte[] current = readSmall(selector);
            if (java.util.Arrays.equals(current, selected)) {
                if (completedRecordingExists(prior)) {
                    atomicReplace(selector, original);
                    outcome = RestoreOutcome.RESTORED;
                }
            } else {
                outcome = RestoreOutcome.GAME_SELECTION_CHANGED;
            }
        }
        ReplayBundle.require(journal.delete(), "Saved selection could not be cleared.");
        return outcome;
    }

    private boolean completedRecordingExists(String pair) {
        try {
            assertCompletedNativeRecording(pair);
            return true;
        } catch (IOException missing) {
            return false;
        }
    }

    private static int separator(byte[] bytes, int offset) throws IOException {
        for (int i = offset; i < bytes.length; i++) if (bytes[i] == 0) return i;
        throw new IOException("Invalid saved replay selection.");
    }

    private static String stem(byte[] manifest) throws IOException {
        String text = new String(manifest, StandardCharsets.US_ASCII);
        ReplayBundle.require(text.matches(PAIR + "(?:\\r?\\n)?"),
                "Finish a native match and leave its Replay button on screen first.");
        return text.trim();
    }

    private static byte[] replacement(String stem, byte[] old) {
        String text = new String(old, StandardCharsets.US_ASCII);
        String newline = text.endsWith("\r\n") ? "\r\n" : text.endsWith("\n") ? "\n" : "";
        return (stem + newline).getBytes(StandardCharsets.US_ASCII);
    }

    private void assertCompletedNativeRecording(String stem) throws IOException {
        String[] names = cache.list();
        ReplayBundle.require(names != null, "Game replay cache is unavailable.");
        TreeMap<Integer, File> chunks = new TreeMap<>();
        Pattern name = Pattern.compile(Pattern.quote(stem) + "\\.([0-9]{1,3})\\.vgr");
        for (String one : names) {
            java.util.regex.Matcher match = name.matcher(one);
            if (match.matches()) {
                int index = Integer.parseInt(match.group(1));
                ReplayBundle.require(chunks.put(index, new File(cache, one)) == null,
                        "Existing native replay contains duplicate chunk numbers.");
            }
        }
        ReplayBundle.require(!chunks.isEmpty() && chunks.firstKey() == 0
                && chunks.lastKey() == chunks.size() - 1, "Existing native replay is incomplete.");
        ReplayBundle.require(hasTerminal(chunks.lastEntry().getValue()),
                "Existing native replay does not have a final result.");
    }

    private static boolean hasTerminal(File file) throws IOException {
        long remaining = file.length();
        ReplayBundle.require(remaining > 0 && remaining <= ReplayBundle.MAX_BYTES,
                "Existing native replay chunk has an invalid size.");
        try (DataInputStream input = new DataInputStream(new BufferedInputStream(new FileInputStream(file)))) {
            while (remaining >= 10) {
                input.readFloat();
                int length = input.readInt();
                int opcode = input.readUnsignedShort();
                if (length < 2 || length > remaining - 8) return false;
                if (opcode == 0x03f1) return true;
                if (input.skipBytes(length - 2) != length - 2) return false;
                remaining -= 8 + length;
            }
            return false;
        }
    }

    private static byte[] readSmall(File file) throws IOException {
        ReplayBundle.require(file.isFile(), "Current native replay selection is unavailable.");
        try (InputStream input = new FileInputStream(file)) {
            ByteArrayOutputStream buffer = new ByteArrayOutputStream();
            ReplayBundle.copyBounded(input, buffer, 512);
            return buffer.toByteArray();
        }
    }

    private void atomicReplace(File file, byte[] data) throws Exception {
        File temp = File.createTempFile("openhalcyon-", ".tmp", file.getParentFile());
        try {
            try (FileOutputStream output = new FileOutputStream(temp)) {
                output.write(data);
                output.getFD().sync();
            }
            rename.replace(temp, file);
        } finally {
            temp.delete();
        }
    }
}
