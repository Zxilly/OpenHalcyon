package org.openhalcyon.replay;

import java.io.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.*;
import java.util.zip.*;
import org.json.JSONObject;

public final class ReplayBundleTest {
    public static void main(String[] args) throws Exception {
        if (args[0].equals("--check-staged")) {
            File directory = new File(args[1]);
            PendingReplay pending = new PendingReplay(directory, (source, destination) -> {
                throw new AssertionError("Read-only subprocess");
            });
            check(pending.exists());
            try (ZipFile zip = new ZipFile(new File(directory, "openhalcyon-pending-replay.zip"))) {
                check(ReplayBundle.validate(zip).terminalTick == 3830);
            }
            return;
        }
        File real = new File(args[0]);
        exerciseStaging(real);
        try (ZipFile zip = new ZipFile(real)) {
            ReplayBundle bundle = ReplayBundle.validate(zip);
            check(bundle.chunks.size() == 20 && bundle.terminalTick == 3830);
            exerciseSelection(zip, bundle);
            reject(zip, (json, files) -> json.put("terminal_tick", 3831));
            reject(zip, (json, files) -> json.put("team_points", new org.json.JSONArray("[16,14]")));
            reject(zip, (json, files) -> json.getJSONArray("chunks").getJSONObject(0).put("sha256", "0".repeat(64)));
            reject(zip, (json, files) -> files.remove("19.vgr"));
            reject(zip, (json, files) -> files.put("../foreign.vgr", new byte[]{1}));
            reject(zip, (json, files) -> json.put("match_uuid", "../unrelated"));
        }
        System.out.println("1 real archive accepted; 6 invalid bundles rejected; cache transaction passed.");
        if (args.length > 1) {
            File nativeCache = new File(args[1]);
            ReplaySelection reader = new ReplaySelection(nativeCache, nativeCache, false,
                    (source, destination) -> { throw new AssertionError("Read-only native fixture"); });
            ReplaySelection.Discovery discovery = reader.discover();
            check(discovery.candidates >= 1 && (!discovery.recordings.isEmpty() || discovery.unconfirmedAlias == 1));
            System.out.println("Archived native cache: " + discovery.recordings.size() + " complete selection(s), " + discovery.unconfirmedAlias + " read-only alias.");
        }
    }

    private static void exerciseStaging(File fixture) throws Exception {
        java.nio.file.Path directory = Files.createTempDirectory("oh-staged-replay-");
        try {
            ReplaySelection.AtomicMove rename = (source, destination) -> Files.move(
                    source.toPath(), destination.toPath(), java.nio.file.StandardCopyOption.REPLACE_EXISTING,
                    java.nio.file.StandardCopyOption.ATOMIC_MOVE);
            PendingReplay first = new PendingReplay(directory.toFile(), rename);
            check(!first.exists());
            try (InputStream archive = new FileInputStream(fixture)) {
                check(first.stage(archive).chunks.size() == 20);
            }
            try {
                first.stage(new ByteArrayInputStream(new byte[]{1}));
                throw new AssertionError("Invalid replacement must leave the staged archive intact");
            } catch (IOException invalid) {
                check(first.exists());
            }
            String java = new File(System.getProperty("java.home"), "bin/java").getPath();
            int result = new ProcessBuilder(java, "-classpath", System.getProperty("java.class.path"),
                    ReplayBundleTest.class.getName(), "--check-staged", directory.toString()).inheritIO().start().waitFor();
            check(result == 0);
            new PendingReplay(directory.toFile(), rename).cancel();
            check(!first.exists());
            System.out.println("Verified archive survives a new process; invalid replacement and explicit cancellation passed.");
        } finally {
            try (java.util.stream.Stream<java.nio.file.Path> paths = Files.walk(directory)) {
                for (java.nio.file.Path path : paths.sorted(Comparator.reverseOrder()).toArray(java.nio.file.Path[]::new)) {
                    Files.delete(path);
                }
            }
        }
    }

    private static void exerciseSelection(ZipFile archive, ReplayBundle bundle) throws Exception {
        java.nio.file.Path root = Files.createTempDirectory("oh-selection-tests-");
        try {
            java.nio.file.Path cache = Files.createDirectory(root.resolve("cache"));
            java.nio.file.Path internal = Files.createDirectory(root.resolve("files"));
            java.nio.file.Path selector = cache.resolve("replayManifest.txt");
            String nativeStem = "11111111-1111-1111-1111-111111111111-22222222-2222-2222-2222-222222222222";
            java.nio.file.Path nativeChunk = cache.resolve(nativeStem + ".0.vgr");
            byte[] nativeBytes;
            try (InputStream input = archive.getInputStream(archive.getEntry("19.vgr"))) {
                nativeBytes = input.readAllBytes();
            }
            Files.write(nativeChunk, nativeBytes);
            String initial = nativeStem + "\r\n";
            String importedPair = "11111111-1111-1111-1111-111111111111-" + bundle.matchUuid;
            Files.writeString(selector, initial);
            ReplaySelection.AtomicMove rename = (source, destination) -> Files.move(
                    source.toPath(), destination.toPath(), java.nio.file.StandardCopyOption.REPLACE_EXISTING,
                    java.nio.file.StandardCopyOption.ATOMIC_MOVE);
            String sessionSelectorName = "replayManifest-11111111-1111-1111-1111-111111111111.txt";
            java.nio.file.Path sessionSelector = cache.resolve(sessionSelectorName);
            Files.writeString(sessionSelector, initial);
            Files.writeString(cache.resolve("replayManifest-22222222-2222-2222-2222-222222222222.txt"), initial);
            Files.writeString(cache.resolve("replayManifest-99999999-9999-9999-9999-999999999999.txt"), "unknown layout");
            ReplaySelection blocked = new ReplaySelection(cache.toFile(), internal.toFile(), false, rename);
            ReplaySelection.Discovery discovery = blocked.discover();
            check(discovery.candidates == 4 && discovery.recordings.size() == 2 && discovery.badFormat == 2);
            ReplaySelection.NativeRecording current = discovery.recordings.stream()
                    .filter(recording -> recording.selector.equals(sessionSelectorName)).findFirst().orElseThrow();
            try {
                blocked.select(archive, bundle, current);
                throw new AssertionError("An unconfirmed native selector must stay untouched");
            } catch (IOException expected) {
                check(!blocked.hasSelection() && Files.readString(selector).equals(initial));
            }
            ReplaySelection confirmed = new ReplaySelection(cache.toFile(), internal.toFile(), true, rename);
            check(confirmed.current(confirmed.discover()).selector.equals("replayManifest.txt"));
            Files.delete(selector);
            check(confirmed.current(confirmed.discover()).selector.equals(sessionSelectorName));
            check(confirmed.stillSelected(current));
            java.nio.file.Path secondSelector = cache.resolve("replayManifest-33333333-3333-3333-3333-333333333333.txt");
            String secondStem = "33333333-3333-3333-3333-333333333333-44444444-4444-4444-4444-444444444444";
            java.nio.file.Path secondChunk = cache.resolve(secondStem + ".0.vgr");
            Files.copy(nativeChunk, secondChunk);
            Files.writeString(secondSelector, secondStem);
            try {
                confirmed.current(confirmed.discover());
                throw new AssertionError("Multiple finished named recordings are ambiguous without a current alias");
            } catch (IOException expected) {
                check(confirmed.discover().recordings.size() == 2);
            }
            Files.delete(secondChunk);
            Files.delete(secondSelector);
            Files.writeString(selector, initial);
            check(current.pair.equals(nativeStem));
            try {
                Files.writeString(sessionSelector, importedPair);
                confirmed.select(archive, bundle, current);
                throw new AssertionError("Select must bind the original room shown for confirmation");
            } catch (IOException expected) {
                check(!confirmed.hasSelection() && Files.readString(selector).equals(initial));
            }
            Files.writeString(sessionSelector, initial);
            confirmed.select(archive, bundle, current);
            check(confirmed.hasSelection() && Files.readString(sessionSelector).equals(importedPair + "\r\n"));
            check(Files.readString(selector).equals(initial));
            check(Arrays.equals(nativeBytes, Files.readAllBytes(nativeChunk)));
            for (ReplayBundle.Chunk chunk : bundle.chunks) {
                try (InputStream input = archive.getInputStream(archive.getEntry(chunk.name))) {
                    check(Arrays.equals(input.readAllBytes(), Files.readAllBytes(cache.resolve(importedPair + "." + chunk.name))));
                }
            }
            check(confirmed.restore() == ReplaySelection.RestoreOutcome.RESTORED);
            check(!confirmed.hasSelection() && Files.readString(sessionSelector).equals(initial));
            confirmed.select(archive, bundle, current);
            check(confirmed.restore() == ReplaySelection.RestoreOutcome.RESTORED);
            ReplaySelection.NativeRecording alias = confirmed.discover().recordings.stream()
                    .filter(recording -> recording.selector.equals("replayManifest.txt")).findFirst().orElseThrow();
            Files.delete(sessionSelector);
            check(confirmed.discover().unconfirmedAlias == 1);
            try {
                confirmed.select(archive, bundle, alias);
                throw new AssertionError("An alias without a named match must remain read-only");
            } catch (IOException expected) {
                check(!confirmed.hasSelection() && Files.readString(selector).equals(initial));
            }
            Files.writeString(sessionSelector, initial);
            confirmed.select(archive, bundle, alias);
            check(Files.readString(selector).equals(importedPair + "\r\n"));
            check(Files.readString(sessionSelector).equals(initial));
            check(confirmed.restore() == ReplaySelection.RestoreOutcome.RESTORED);
            check(Files.readString(selector).equals(initial));

            java.nio.file.Path collision = cache.resolve(importedPair + ".0.vgr");
            byte[] fullChunk = Files.readAllBytes(collision);
            Files.write(collision, new byte[1]);
            try {
                confirmed.select(archive, bundle, current);
                throw new AssertionError("A different existing chunk must never be overwritten");
            } catch (IOException expected) {
                check(!confirmed.hasSelection() && Files.readString(sessionSelector).equals(initial));
                check(Files.size(collision) == 1);
            }
            Files.write(collision, fullChunk);
            confirmed.select(archive, bundle, current);
            String newer = "33333333-3333-3333-3333-333333333333-44444444-4444-4444-4444-444444444444";
            Files.writeString(sessionSelector, newer);
            check(confirmed.restore() == ReplaySelection.RestoreOutcome.GAME_SELECTION_CHANGED);
            check(!confirmed.hasSelection() && Files.readString(sessionSelector).equals(newer));

            Files.writeString(sessionSelector, initial);
            for (ReplayBundle.Chunk chunk : bundle.chunks) {
                Files.delete(cache.resolve(importedPair + "." + chunk.name));
            }
            ReplaySelection interrupted = new ReplaySelection(cache.toFile(), internal.toFile(), true, (source, destination) -> {
                if (destination.getName().endsWith(".1.vgr")) throw new IOException("Interrupted during staging");
                rename.replace(source, destination);
            });
            try {
                interrupted.select(archive, bundle, current);
                throw new AssertionError("Expected staging interruption");
            } catch (IOException expected) {
                check(!interrupted.hasSelection() && Files.readString(sessionSelector).equals(initial));
                check(Arrays.equals(Files.readAllBytes(collision), fullChunk));
                check(!Files.exists(cache.resolve(importedPair + ".1.vgr")));
            }
            confirmed.select(archive, bundle, current);
            Files.delete(sessionSelector);
            check(confirmed.restore() == ReplaySelection.RestoreOutcome.RECORDING_RECLAIMED);
            check(!confirmed.hasSelection() && !Files.exists(sessionSelector));

            Files.writeString(sessionSelector, initial);
            confirmed.select(archive, bundle, current);
            Files.delete(nativeChunk);
            check(confirmed.restore() == ReplaySelection.RestoreOutcome.RECORDING_RECLAIMED);
            check(!confirmed.hasSelection() && Files.readString(sessionSelector).equals(importedPair + "\r\n"));
        } finally {
            try (java.util.stream.Stream<java.nio.file.Path> paths = Files.walk(root)) {
                for (java.nio.file.Path path : paths.sorted(Comparator.reverseOrder()).toArray(java.nio.file.Path[]::new)) {
                    Files.delete(path);
                }
            }
        }
    }

    private interface Edit {
        void apply(JSONObject metadata, Map<String, byte[]> files) throws Exception;
    }

    private static void reject(ZipFile original, Edit edit) throws Exception {
        Map<String, byte[]> contents = new LinkedHashMap<>();
        for (ZipEntry entry : Collections.list(original.entries())) {
            try (InputStream input = original.getInputStream(entry)) {
                contents.put(entry.getName(), input.readAllBytes());
            }
        }
        JSONObject json = new JSONObject(new String(contents.remove("replay.json"), StandardCharsets.UTF_8));
        edit.apply(json, contents);
        contents.put("replay.json", json.toString().getBytes(StandardCharsets.UTF_8));
        File temp = Files.createTempFile("oh-replay-test-", ".zip").toFile();
        try {
            try (ZipOutputStream out = new ZipOutputStream(new FileOutputStream(temp))) {
                for (Map.Entry<String, byte[]> file : contents.entrySet()) {
                    out.putNextEntry(new ZipEntry(file.getKey()));
                    out.write(file.getValue());
                    out.closeEntry();
                }
            }
            try (ZipFile zip = new ZipFile(temp)) {
                ReplayBundle.validate(zip);
                throw new AssertionError("Unexpectedly accepted invalid replay bundle");
            } catch (IOException expected) {
                // Expected contract rejection.
            }
        } finally {
            Files.delete(temp.toPath());
        }
    }

    private static void check(boolean condition) {
        if (!condition) throw new AssertionError("Unexpected archive witness");
    }
}
