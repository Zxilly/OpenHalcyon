package org.openhalcyon.replay;

import java.io.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.util.*;
import java.util.zip.ZipFile;

public final class ReplayNameSwapTest {
    private static final String SESSION = "11111111-1111-1111-1111-111111111111";
    private static final String MATCH = "22222222-2222-2222-2222-222222222222";
    private static final String PAIR = SESSION + "-" + MATCH;
    private static final String SELECTOR = "replayManifest-" + SESSION + ".txt";
    private static final byte[] TEXT = (PAIR + "\r\n").getBytes(StandardCharsets.US_ASCII);
    private static final ReplaySelection.AtomicMove MOVE = (source, destination) ->
            Files.move(source.toPath(), destination.toPath(), StandardCopyOption.ATOMIC_MOVE,
                    StandardCopyOption.REPLACE_EXISTING);

    public static void main(String[] args) throws Exception {
        try (ZipFile archive = new ZipFile(args[0])) {
            ReplayBundle bundle = ReplayBundle.validate(archive);
            List<byte[]> imports = new ArrayList<>();
            for (ReplayBundle.Chunk chunk : bundle.chunks) {
                try (InputStream input = archive.getInputStream(archive.getEntry(chunk.name))) {
                    imports.add(input.readAllBytes());
                }
            }
            for (int interruption = 0; interruption < imports.size(); interruption++) {
                final int fault = interruption;
                cases(archive, bundle, imports, 3, (cache, files, original, row) -> {
                    ReplayNameSwap interrupted = transaction(cache, files, (src, dest) -> {
                        if (dest.getName().equals(chunk(fault))) throw new IOException("Interrupted mount.");
                        MOVE.replace(src, dest);
                    });
                    expectError(() -> interrupted.mount(archive, bundle, row));
                    check(interrupted.active(), "mount had a durable recovery record");
                    ReplayNameSwap resumed = transaction(cache, files, MOVE);
                    resumed.restore();
                    verify(cache, original);
                    check(!resumed.active(), "recovery finished");
                });
            }
            cases(archive, bundle, imports, imports.size() + 3, (cache, files, original, row) -> {
                ReplayNameSwap swap = transaction(cache, files, MOVE);
                swap.mount(archive, bundle, row);
                verify(cache, imports);
                check(swap.active(), "mounted journal exists");
                ReplayNameSwap interruptedRestore = transaction(cache, files, (src, dest) -> {
                    if (dest.getName().equals(chunk(10))) throw new IOException("Interrupted restore.");
                    MOVE.replace(src, dest);
                });
                expectError(() -> interruptedRestore.restore());
                check(interruptedRestore.active(), "restore journal survives");
                transaction(cache, files, MOVE).restore();
                verify(cache, original);
            });
            cases(archive, bundle, imports, 3, (cache, files, original, row) -> {
                ReplayNameSwap swap = transaction(cache, files, MOVE);
                swap.mount(archive, bundle, row);
                byte[] foreign = "later native write".getBytes(StandardCharsets.US_ASCII);
                Path changed = cache.resolve(chunk(1));
                Files.write(changed, foreign);
                expectError(() -> swap.restore());
                check(swap.active() && Arrays.equals(Files.readAllBytes(changed), foreign)
                        && Arrays.equals(Files.readAllBytes(cache.resolve(chunk(0))), imports.get(0)),
                        "conflicting recording and other files preserved");
                ByteArrayOutputStream saved = new ByteArrayOutputStream();
                swap.exportOriginal(saved);
                try (java.util.zip.ZipInputStream zip = new java.util.zip.ZipInputStream(
                        new ByteArrayInputStream(saved.toByteArray()))) {
                    check(zip.getNextEntry().getName().equals(SELECTOR) && Arrays.equals(zip.readAllBytes(), TEXT),
                            "saved exact selector");
                    for (int index = 0; index < original.size(); index++) {
                        check(zip.getNextEntry().getName().equals(chunk(index)) &&
                                Arrays.equals(zip.readAllBytes(), original.get(index)), "saved exact original chunk");
                    }
                    check(zip.getNextEntry() == null && swap.active(), "export preserves the conflict journal");
                }
                Files.delete(changed);
                check(swap.restore(), "missing original chunk can be restored");
                verify(cache, original);
            });
            cases(archive, bundle, imports, 3, (cache, files, original, row) -> {
                ReplayNameSwap swap = transaction(cache, files, MOVE);
                swap.mount(archive, bundle, row);
                Files.delete(cache.resolve(chunk(0)));
                Files.writeString(cache.resolve(SELECTOR), "newer selector");
                check(!swap.restore() && !swap.active() && Files.readString(cache.resolve(SELECTOR)).equals("newer selector"),
                        "old pair restored while newer selector and private backup are preserved");
                check(Arrays.equals(Files.readAllBytes(cache.resolve(chunk(0))), original.get(0)), "restored missing old chunk");
                Files.write(cache.resolve(SELECTOR), TEXT);
                verify(cache, original);
            });
            cases(archive, bundle, imports, 3, (cache, files, original, row) -> {
                ReplayNameSwap swap = transaction(cache, files, MOVE);
                swap.mount(archive, bundle, row);
                Files.delete(cache.resolve(chunk(0)));
                Files.delete(cache.resolve(SELECTOR));
                check(!swap.restore() && !swap.active() && !Files.exists(cache.resolve(SELECTOR)),
                        "old pair restored without resurrecting a missing selector");
                Files.write(cache.resolve(SELECTOR), TEXT);
                verify(cache, original);
            });
            cases(archive, bundle, imports, 3, (cache, files, original, row) -> {
                ReplayNameSwap swap = transaction(cache, files, MOVE);
                swap.mount(archive, bundle, row);
                Path changed = cache.resolve(chunk(0));
                Files.write(changed, original.get(0));
                Files.writeString(changed, "additional bytes", StandardOpenOption.APPEND);
                byte[] conflict = Files.readAllBytes(changed);
                Files.writeString(cache.resolve(chunk(1)), "additional bytes", StandardOpenOption.APPEND);
                String diagnostic = swap.diagnose(bundle);
                check(diagnostic.contains("Unknown: 2")
                        && diagnostic.contains("verified original prefix and extra bytes: 1")
                        && diagnostic.contains("verified mounted prefix and extra bytes: 1")
                        && Arrays.equals(Files.readAllBytes(changed), conflict), "diagnosis is read-only");
                expectError(() -> swap.restore());
                swap.archiveWithoutRestoring();
                check(!swap.active() && Arrays.equals(Files.readAllBytes(changed), conflict),
                        "archiving leaves conflicting bytes untouched");
                try (java.util.stream.Stream<Path> paths = Files.list(files)) {
                    Path backup = paths.filter(Files::isDirectory).findFirst().orElseThrow();
                    check(Files.isRegularFile(backup.resolve("recovery-record")) &&
                            Arrays.equals(Files.readAllBytes(backup.resolve("0.vgr")), original.get(0)),
                            "archiving preserves the original and recovery record");
                }
            });
            cases(archive, bundle, imports, 3, (cache, files, original, row) -> {
                ReplayNameSwap swap = new ReplayNameSwap(cache.toFile(), files.toFile(), MOVE, directory -> {
                    if (directory.toPath().equals(files)) throw new IOException("Journal directory sync failed.");
                });
                expectError(() -> swap.mount(archive, bundle, row));
                verify(cache, original);
                transaction(cache, files, MOVE).restore();
                verify(cache, original);
            });
            cases(archive, bundle, imports, 3, (cache, files, original, row) -> {
                ReplayNameSwap swap = transaction(cache, files, MOVE);
                swap.mount(archive, bundle, row);
                ReplayNameSwap fuse = new ReplayNameSwap(cache.toFile(), files.toFile(), MOVE, directory -> {
                    if (directory.toPath().equals(cache)) {
                        throw new ReplayNameSwap.DirectorySyncUnavailable(new IOException("Directory sync unsupported"));
                    }
                });
                check(!fuse.restore() && !fuse.active(), "unsupported Android cache sync cannot block use");
                verify(cache, original);
                try (java.util.stream.Stream<Path> paths = Files.list(files)) {
                    Path backup = paths.filter(Files::isDirectory).findFirst().orElseThrow();
                    check(Files.isRegularFile(backup.resolve("recovery-record")) &&
                            Arrays.equals(Files.readAllBytes(backup.resolve("0.vgr")), original.get(0)),
                            "private backup and recovery index retained");
                }
                swap.mount(archive, bundle, row);
                check(swap.restore(), "next recording can be mounted and restored normally");
            });
        }
        System.out.println("Original-name swap: 20 mount interruptions, length changes, interrupted restore, conflict and sync fallback passed.");
    }

    private interface Case {
        void run(Path cache, Path files, List<byte[]> original, ReplaySelection.NativeRecording row) throws Exception;
    }

    private static void cases(ZipFile archive, ReplayBundle bundle, List<byte[]> imported, int count, Case test) throws Exception {
        Path root = Files.createTempDirectory("oh-original-name-test-");
        try {
            Path cache = Files.createDirectory(root.resolve("cache"));
            Path files = Files.createDirectory(root.resolve("files"));
            Files.write(cache.resolve(SELECTOR), TEXT);
            List<byte[]> original = new ArrayList<>();
            for (int index = 0; index < count; index++) {
                byte[] bytes = ("exact old replay chunk " + index).getBytes(StandardCharsets.US_ASCII);
                original.add(bytes);
                Files.write(cache.resolve(chunk(index)), bytes);
            }
            Files.writeString(cache.resolve("unrelated.0.vgr"), "unrelated");
            ReplaySelection.NativeRecording recording = new ReplaySelection.NativeRecording(SELECTOR, PAIR, TEXT, 0);
            test.run(cache, files, original, recording);
            check(Files.readString(cache.resolve("unrelated.0.vgr")).equals("unrelated"), "unrelated chunk untouched");
        } finally {
            try (java.util.stream.Stream<Path> paths = Files.walk(root)) {
                for (Path path : paths.sorted(Comparator.reverseOrder()).toArray(Path[]::new)) Files.delete(path);
            }
        }
    }

    private interface Work { void run() throws Exception; }

    private static void expectError(Work operation) throws Exception {
        try {
            operation.run();
            throw new AssertionError("Expected transaction refusal/interruption");
        } catch (IOException expected) {
            // The transaction can be inspected and then recovered.
        }
    }

    private static ReplayNameSwap transaction(Path cache, Path files, ReplaySelection.AtomicMove move) {
        return new ReplayNameSwap(cache.toFile(), files.toFile(), move, directory -> {});
    }

    private static String chunk(int index) { return PAIR + "." + index + ".vgr"; }

    private static void verify(Path cache, List<byte[]> expected) throws IOException {
        try (java.util.stream.Stream<Path> paths = Files.list(cache)) {
            check(paths.filter(path -> path.getFileName().toString().startsWith(PAIR + ".")).count()
                    == expected.size(), "matching chunk count");
        }
        for (int index = 0; index < expected.size(); index++) {
            check(Arrays.equals(Files.readAllBytes(cache.resolve(chunk(index))), expected.get(index)), "matching chunk bytes");
        }
        check(Arrays.equals(Files.readAllBytes(cache.resolve(SELECTOR)), TEXT), "native selector unchanged");
    }

    private static void check(boolean condition, String message) {
        if (!condition) throw new AssertionError(message);
    }
}
