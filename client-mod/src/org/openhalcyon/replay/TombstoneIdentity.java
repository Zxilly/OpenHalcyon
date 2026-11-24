package org.openhalcyon.replay;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.text.ParsePosition;
import java.text.SimpleDateFormat;
import java.util.Date;
import java.util.Locale;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/** Reads only the identity fields of Android's debuggerd Tombstone protobuf. */
final class TombstoneIdentity {
    private static final Pattern TIME =
            Pattern.compile("(\\d{4}-\\d{2}-\\d{2} \\d{2}:\\d{2}:\\d{2})(?:\\.(\\d{1,9}))? ?([+-]\\d{4})");
    private static final long MAX_TIME_DIFFERENCE_MS = 30_000;

    static boolean matches(byte[] bytes, String process, int pid, int uid, long time, int signal)
            throws IOException {
        Wire wire = new Wire(bytes, 0, bytes.length);
        String command = null;
        String timestamp = null;
        long actualPid = -1;
        long actualUid = -1;
        long actualSignal = -1;
        while (wire.offset < wire.end) {
            long tag = wire.tag();
            if (tag == 40) { // Tombstone.pid, varint field 5
                actualPid = wire.varint();
            } else if (tag == 56) { // Tombstone.uid
                actualUid = wire.varint();
            } else if (tag == 34) { // Tombstone.timestamp
                timestamp = wire.text();
            } else if (tag == 74 && command == null) { // first command_line argument
                command = wire.text();
            } else if (tag == 82) { // signal_info
                Wire info = wire.message();
                while (info.offset < info.end) {
                    long field = info.tag();
                    if (field == 8) actualSignal = info.varint(); // Signal.number
                    else info.skip(field);
                }
            } else {
                wire.skip(tag);
            }
        }
        if (actualPid != pid || actualUid != uid || !process.equals(command)
                || actualSignal <= 0 || (signal > 0 && actualSignal != signal) || timestamp == null) {
            return false;
        }
        Matcher stamp = TIME.matcher(timestamp);
        if (!stamp.matches()) return false;
        String fraction = stamp.group(2);
        String millis = fraction == null ? "000" : (fraction + "000").substring(0, 3);
        SimpleDateFormat format = new SimpleDateFormat("yyyy-MM-dd HH:mm:ss.SSS Z", Locale.ROOT);
        format.setLenient(false);
        Date value = format.parse(stamp.group(1) + "." + millis + " " + stamp.group(3), new ParsePosition(0));
        return value != null && value.getTime() >= time - MAX_TIME_DIFFERENCE_MS
                && value.getTime() <= time + MAX_TIME_DIFFERENCE_MS;
    }

    private static final class Wire {
        private final byte[] bytes;
        private final int end;
        private int offset;

        Wire(byte[] bytes, int offset, int end) {
            this.bytes = bytes;
            this.offset = offset;
            this.end = end;
        }

        long varint() throws IOException {
            long result = 0;
            for (int shift = 0; shift < 64 && offset < end; shift += 7) {
                int next = bytes[offset++] & 255;
                if (shift == 63 && next > 1) break;
                result |= (long) (next & 127) << shift;
                if (next < 128) return result;
            }
            throw new IOException("Invalid protobuf varint");
        }

        long tag() throws IOException {
            long tag = varint();
            if (tag < 8 || tag > 0xffffffffL) throw new IOException("Invalid protobuf tag");
            return tag;
        }

        int advance(long size) throws IOException {
            if (size < 0 || size > end - offset) throw new IOException("Truncated protobuf field");
            int start = offset;
            offset += (int) size;
            return start;
        }

        String text() throws IOException {
            int start = advance(varint());
            if (offset - start > 1024) throw new IOException("Oversized identity");
            return new String(bytes, start, offset - start, StandardCharsets.UTF_8);
        }

        Wire message() throws IOException {
            int start = advance(varint());
            return new Wire(bytes, start, offset);
        }

        void skip(long tag) throws IOException {
            switch ((int) (tag & 7)) {
                case 0: varint(); break;
                case 1: advance(8); break;
                case 2: advance(varint()); break;
                case 5: advance(4); break;
                default: throw new IOException("Unsupported protobuf field");
            }
        }
    }
}
