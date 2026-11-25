package org.openhalcyon.replay;

import java.io.*;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.zip.ZipFile;

final class PendingReplay {
    static final ExecutorService IO = Executors.newSingleThreadExecutor();
    private final File archive;
    private final ReplaySelection.AtomicMove rename;

    PendingReplay(File directory, ReplaySelection.AtomicMove rename) {
        archive = new File(directory, "openhalcyon-pending-replay.zip");
        this.rename = rename;
    }

    File file() { return archive; }

    boolean exists() { return archive.isFile(); }

    ReplayBundle stage(InputStream source) throws Exception {
        ReplayBundle.require(source != null, "Could not open the selected document.");
        File temporary = File.createTempFile("openhalcyon-stage-", ".tmp", archive.getParentFile());
        try {
            try (FileOutputStream output = new FileOutputStream(temporary)) {
                ReplayBundle.copyBounded(source, output, ReplayBundle.MAX_BYTES);
                output.getFD().sync();
            }
            return publish(temporary);
        } finally {
            temporary.delete();
        }
    }

    ReplayBundle publish(File temporary) throws Exception {
        ReplayBundle bundle;
        try (ZipFile zip = new ZipFile(temporary)) {
            bundle = ReplayBundle.validate(zip);
        }
        rename.replace(temporary, archive);
        return bundle;
    }

    void cancel() throws IOException {
        ReplayBundle.require(!exists() || archive.delete(), "Could not clear the staged archive.");
    }

    ReplayBundle stagedBundle() throws Exception {
        if (!exists()) return null;
        try (ZipFile zip = new ZipFile(archive)) {
            return ReplayBundle.validate(zip);
        }
    }

    ReplayBundle mount(ReplayNameSwap swap, ReplaySelection.NativeRecording recording) throws Exception {
        ReplayBundle.require(exists(), "There is no staged archive.");
        try (ZipFile zip = new ZipFile(archive)) {
            ReplayBundle bundle = ReplayBundle.validate(zip);
            swap.mount(zip, bundle, recording);
            return bundle;
        }
    }
}
