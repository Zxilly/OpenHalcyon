package org.openhalcyon.replay;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.time.Instant;

public final class TombstoneIdentityTest {
    private static final String PROCESS = "com.example.game";
    private static final int PID = 9182;
    private static final int UID = 10142;
    private static final long EXIT = Instant.parse("2026-11-24T15:56:47.244Z").toEpochMilli();

    private static void varint(ByteArrayOutputStream output, int value) {
        while (value > 127) {
            output.write((value & 127) | 128);
            value >>>= 7;
        }
        output.write(value);
    }

    private static void field(ByteArrayOutputStream output, int tag, byte[] value) {
        varint(output, tag);
        varint(output, value.length);
        output.write(value, 0, value.length);
    }

    private static byte[] identity(String timestamp) {
        ByteArrayOutputStream b = new ByteArrayOutputStream();
        field(b, 34, timestamp.getBytes(StandardCharsets.UTF_8));
        varint(b, 40);
        varint(b, PID);
        varint(b, 56);
        varint(b, UID);
        field(b, 74, PROCESS.getBytes(StandardCharsets.UTF_8));
        field(b, 82, new byte[]{8, 11});
        return b.toByteArray();
    }

    private static void check(boolean condition) {
        if (!condition) throw new AssertionError();
    }

    public static void main(String[] args) throws IOException {
        byte[] matching = identity("2026-11-24 23:56:47.111222333+0800");
        check(TombstoneIdentity.matches(matching, PROCESS, PID, UID, EXIT, 11));
        check(TombstoneIdentity.matches(identity("2026-11-24 23:56:47.111 +0800"), PROCESS, PID, UID, EXIT, 11));
        check(!TombstoneIdentity.matches(matching, PROCESS, PID + 1, UID, EXIT, 11));
        check(!TombstoneIdentity.matches(matching, PROCESS, PID, UID + 1, EXIT, 11));
        check(!TombstoneIdentity.matches(matching, PROCESS + ":other", PID, UID, EXIT, 11));
        check(!TombstoneIdentity.matches(matching, PROCESS, PID, UID, EXIT + 61_000, 11));
        check(!TombstoneIdentity.matches(matching, PROCESS, PID, UID, EXIT, 6));
        try {
            byte[] anr = "----- pid 9182 at 2026-11-24 -----".getBytes(StandardCharsets.UTF_8);
            check(!TombstoneIdentity.matches(anr, PROCESS, PID, UID, EXIT, 11));
        } catch (IOException expected) {
            // The ordinary ANR text is not recognized as native protobuf.
        }
    }
}
