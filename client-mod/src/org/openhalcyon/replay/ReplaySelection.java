package org.openhalcyon.replay;

import java.io.*;
import java.nio.charset.StandardCharsets;
import java.util.TreeMap;
import java.util.regex.Pattern;
import java.util.zip.ZipFile;

final class ReplaySelection {
    private static final String SELECTOR = "replayManifest.txt";
    private static final String PAIR = "[a-f0-9]{8}(-[a-f0-9]{4}){3}-[a-f0-9]{12}-"
            + "[a-f0-9]{8}(-[a-f0-9]{4}){3}-[a-f0-9]{12}";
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

    String currentRecording() throws IOException {
        ReplayBundle.require(cache != null && cache.isDirectory(), "Game replay cache is unavailable.");
        String current = stem(readSmall(new File(cache, SELECTOR)));
        assertCompletedNativeRecording(current);
        return current;
    }

    void select(ZipFile zip, ReplayBundle bundle, String requestedCurrent) throws Exception {
        ReplayBundle.require(nativeSelectorVerified, "This game build has no verified replay selector.");
        ReplayBundle.require(cache != null && cache.isDirectory(), "Game replay cache is unavailable.");
        ReplayBundle.require(!hasSelection(), "Restore the previous recording before selecting another.");
        File selector = new File(cache, SELECTOR);
        byte[] original = readSmall(selector);
        String oldStem = stem(original);
        ReplayBundle.require(oldStem.equals(requestedCurrent), "The game selected a different recording. Check its results screen again.");
        assertCompletedNativeRecording(oldStem);
        ReplayBundle.require(!oldStem.equals(bundle.stem), "This recording is already selected.");
        File[] existing = cache.listFiles((directory, name) -> name.startsWith(bundle.stem + "."));
        ReplayBundle.require(existing != null && existing.length == 0, "This recording pair already exists.");
        java.util.List<File> staged = new java.util.ArrayList<>();
        try {
            // The selector stays on the original recording until every chunk is durable.
            for (ReplayBundle.Chunk chunk : bundle.chunks) {
                File destination = new File(cache, bundle.stem + "." + chunk.name);
                ReplayBundle.require(destination.createNewFile(), "Replay chunk already exists.");
                staged.add(destination);
                try (InputStream input = zip.getInputStream(zip.getEntry(chunk.name));
                     FileOutputStream output = new FileOutputStream(destination)) {
                    ReplayBundle.copyBounded(input, output, chunk.size);
                    output.getFD().sync();
                }
                ReplayBundle.require(destination.length() == chunk.size, "Replay chunk changed after verification.");
            }
            byte[] replacement = replacement(bundle.stem, original);
            ByteArrayOutputStream state = new ByteArrayOutputStream();
            state.write(replacement);
            state.write(0);
            state.write(original);
            atomicReplace(journal, state.toByteArray());
            ReplayBundle.require(java.util.Arrays.equals(original, readSmall(selector)),
                    "Game changed the replay selection. Restore the pending selection before trying again.");
            atomicReplace(selector, replacement);
        } catch (Exception failure) {
            if (!hasSelection()) {
                for (File chunk : staged) chunk.delete();
            }
            throw failure;
        }
    }

    void restore() throws Exception {
        ReplayBundle.require(cache != null && cache.isDirectory(), "Game replay cache is unavailable.");
        byte[] state = readSmall(journal);
        int split = 0;
        while (split < state.length && state[split] != 0) split++;
        ReplayBundle.require(split > 0 && split < state.length - 1, "Invalid saved replay selection.");
        byte[] selected = java.util.Arrays.copyOfRange(state, 0, split);
        byte[] original = java.util.Arrays.copyOfRange(state, split + 1, state.length);
        String prior = stem(original);
        stem(selected);
        File selector = new File(cache, SELECTOR);
        byte[] current = readSmall(selector);
        if (java.util.Arrays.equals(current, selected)) {
            assertCompletedNativeRecording(prior);
            atomicReplace(selector, original);
        }
        // A newer ordinary game selection remains intact.
        ReplayBundle.require(journal.delete(), "Restored selection could not be cleared.");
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
