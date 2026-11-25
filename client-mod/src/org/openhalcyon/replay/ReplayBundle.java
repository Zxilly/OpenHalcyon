package org.openhalcyon.replay;

import java.io.*;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.util.*;
import java.util.zip.*;
import org.json.*;

final class ReplayBundle {
    static final long MAX_BYTES = 64L * 1024 * 1024;
    static final int MAX_CHUNKS = 120;
    private static final int MAX_FRAME = 1024 * 1024;
    private static final int END_MATCH = 0x03f1;
    private static final int MATCH_SETTINGS = 0x03e9;
    private static final int PLAYER_PREAMBLE = 0x03ee;
    private static final int POST_MATCH_STATS = 0x048d;
    private static final int MODE_VAR = 0x041f;
    private static final int TEAM_ONE_SCORE = 0x7c9ddf52;
    private static final int TEAM_TWO_SCORE = 0xe674f03d;
    private static final int OWNER_ACTOR = 1500;
    final String matchUuid;
    final int terminalTick;
    final List<Chunk> chunks;

    private ReplayBundle(String matchUuid, int terminalTick, List<Chunk> chunks) {
        this.matchUuid = matchUuid;
        this.terminalTick = terminalTick;
        this.chunks = chunks;
    }

    static final class Chunk {
        final String name;
        final long size;
        final String sha;

        Chunk(String name, long size, String sha) {
            this.name = name;
            this.size = size;
            this.sha = sha;
        }
    }

    static ReplayBundle validate(ZipFile zip) throws Exception {
        Set<String> names = new HashSet<>();
        Enumeration<? extends ZipEntry> entries = zip.entries();
        long bytes = 0;
        while (entries.hasMoreElements()) {
            ZipEntry entry = entries.nextElement();
            long size = entry.getSize();
            require(!entry.isDirectory() && names.add(entry.getName()), "Duplicate or directory entry.");
            require(names.size() <= MAX_CHUNKS + 1 && size > 0 && size <= MAX_BYTES - bytes,
                    "Replay bundle exceeds supported size.");
            bytes += size;
        }
        ZipEntry metadata = zip.getEntry("replay.json");
        require(metadata != null && metadata.getSize() <= 64 * 1024, "Missing replay metadata.");
        JSONObject json;
        try (InputStream input = zip.getInputStream(metadata)) {
            ByteArrayOutputStream output = new ByteArrayOutputStream();
            copyBounded(input, output, 64 * 1024);
            json = new JSONObject(new String(output.toByteArray(), StandardCharsets.UTF_8));
        }
        String queue = json.getString("mode");
        boolean pvp = queue.equals("blitz_pvp_pure");
        require(json.getInt("version") == 1 && json.getInt("seat") == 0
                && (queue.equals("blitz_bots_solo") || pvp), "Unsupported replay bundle type.");
        String match = uuid(json.getString("match_uuid"));
        String stream = uuid(json.getString("stream_uuid"));
        require(!match.equals(stream), "Replay match and stream identity must differ.");
        JSONArray roster = json.getJSONArray("heroes");
        require(roster.length() == 6, "Blitz replay needs six heroes.");
        int blue = 0;
        for (int i = 0; i < roster.length(); i++) {
            JSONObject row = roster.getJSONObject(i);
            int team = row.getInt("team");
            require((team == 0 || team == 1) && row.getString("hero").matches("[A-Za-z0-9_]{1,32}"),
                    "Invalid hero in replay roster.");
            blue += team == 0 ? 1 : 0;
        }
        require(blue == 3, "Incorrect Blitz team sizes.");
        JSONArray score = json.getJSONArray("team_points");
        require(score.length() == 2 && score.getInt(0) >= 0 && score.getInt(1) >= 0,
                "Invalid team points.");
        int terminal = json.getInt("terminal_tick");
        require(terminal > 0 && terminal <= 72000, "Invalid terminal tick.");

        JSONArray chunks = json.getJSONArray("chunks");
        require(chunks.length() > 0 && chunks.length() <= MAX_CHUNKS
                && names.size() == chunks.length() + 1, "Replay chunk list is incomplete.");
        List<Chunk> parsed = new ArrayList<>();
        FrameAudit audit = new FrameAudit(pvp);
        for (int i = 0; i < chunks.length(); i++) {
            JSONObject row = chunks.getJSONObject(i);
            String name = i + ".vgr";
            require(row.getInt("index") == i && row.getString("name").equals(name),
                    "Replay chunk numbers must be contiguous.");
            long size = row.getLong("size");
            String sha = row.getString("sha256");
            ZipEntry entry = zip.getEntry(name);
            require(entry != null && entry.getSize() == size && sha.matches("[a-f0-9]{64}"),
                    "Replay chunk size or hash is invalid.");
            MessageDigest digest = MessageDigest.getInstance("SHA-256");
            try (InputStream input = zip.getInputStream(entry);
                 java.security.DigestInputStream hashing = new java.security.DigestInputStream(input, digest);
                 DataInputStream chunk = new DataInputStream(new BufferedInputStream(hashing))) {
                audit.readChunk(chunk, size);
            }
            require(hex(digest.digest()).equals(sha), "Replay integrity verification failed.");
            parsed.add(new Chunk(name, size, sha));
        }
        require(audit.ended && audit.statistics && audit.settings && audit.lastTick == terminal,
                "Replay is missing its declared natural final result.");
        require(audit.winner == json.getInt("winning_wire_team")
                && audit.blueScore == score.getInt(0) && audit.redScore == score.getInt(1),
                "Declared Blitz result does not match recorded team state.");
        int winningPoints = score.getInt(audit.winner - 1);
        int otherPoints = score.getInt(2 - audit.winner);
        require(audit.surrender || winningPoints > otherPoints, "Replay winner and score disagree.");
        return new ReplayBundle(match, terminal, parsed);
    }

    private static final class FrameAudit {
        final boolean pvp;
        boolean surrender;
        FrameAudit(boolean pvp) { this.pvp = pvp; }
        int lastTick = -1;
        int winner;
        int blueScore = -1;
        int redScore = -1;
        boolean ended;
        boolean statistics;
        boolean settings;

        void readChunk(DataInputStream input, long remaining) throws IOException {
            byte[] skip = new byte[8192];
            while (remaining != 0) {
                require(remaining >= 10 && !ended, "Invalid replay record boundary.");
                float seconds = input.readFloat();
                int length = input.readInt();
                int opcode = input.readUnsignedShort();
                int tick = Math.round(seconds * 20);
                require(!Float.isNaN(seconds) && !Float.isInfinite(seconds) && seconds >= 0
                        && tick >= lastTick && Math.abs(seconds * 20 - tick) < 0.02f
                        && length >= 2 && length <= MAX_FRAME && length <= remaining - 8,
                        "Invalid replay timestamp or frame size.");
                if (lastTick == -1) {
                    require(tick == 0 && (opcode == MATCH_SETTINGS || (pvp && opcode == PLAYER_PREAMBLE)), "Missing initial match settings.");
                }
                if (!settings && opcode != MATCH_SETTINGS) {
                    require(pvp && tick == 0 && opcode == PLAYER_PREAMBLE, "Unexpected replay preamble.");
                }
                lastTick = tick;
                remaining -= 8 + length;
                int body = length - 2;
                if (!settings && opcode == MATCH_SETTINGS) {
                    require(body == 101 || body == 102, "Invalid match settings size.");
                    byte[] data = new byte[body];
                    input.readFully(data);
                    int modeEnd = 32;
                    while (modeEnd < 96 && data[modeEnd] != 0) modeEnd++;
                    String mode = new String(data, 32, modeEnd - 32, StandardCharsets.US_ASCII);
                    require(java.nio.ByteBuffer.wrap(data).getInt() == OWNER_ACTOR, "Not the seat-zero recording.");
                    require(mode.equals(pvp ? "*GameMode_Blitz_Pure*" : "*GameMode_Blitz_SoloBots*"), "Not a native Blitz record.");
                    settings = true;
                } else if (opcode == MODE_VAR) {
                    require(body == 8 || body == 14, "Invalid mode variable body.");
                    int key = input.readInt();
                    int value = input.readInt();
                    if (key == TEAM_ONE_SCORE) blueScore = value;
                    if (key == TEAM_TWO_SCORE) redScore = value;
                    for (int i = 8; i < body; i++) {
                        require(input.readUnsignedByte() == 0, "Invalid mode variable padding.");
                    }
                } else if (opcode == END_MATCH) {
                    require((body == 5 || body == 6) && statistics, "Invalid terminal frame.");
                    winner = input.readInt();
                    int reason = input.readUnsignedByte();
                    surrender = pvp && reason == 2;
                    require((winner == 1 || winner == 2) && (reason == 3 || surrender),
                            "Unsupported Blitz terminal reason.");
                    if (body == 6) require(input.readUnsignedByte() == 0, "Invalid terminal padding.");
                    ended = true;
                } else {
                    if (opcode == POST_MATCH_STATS) statistics = true;
                    while (body > 0) {
                        int lengthToRead = Math.min(body, skip.length);
                        input.readFully(skip, 0, lengthToRead);
                        body -= lengthToRead;
                    }
                }
            }
            require(input.read() == -1, "Replay chunk contains excess data.");
        }
    }

    static String uuid(String value) throws IOException {
        require(value.matches("[a-f0-9]{8}(-[a-f0-9]{4}){3}-[a-f0-9]{12}"),
                "Replay identity must be a canonical UUID.");
        return value;
    }

    static void copyBounded(InputStream input, OutputStream output, long limit) throws IOException {
        byte[] buffer = new byte[8192];
        for (int read; (read = input.read(buffer)) != -1; ) {
            require(read <= limit, "Replay bundle exceeds supported size.");
            output.write(buffer, 0, read);
            limit -= read;
        }
    }

    static String hex(byte[] bytes) {
        StringBuilder result = new StringBuilder(bytes.length * 2);
        for (byte b : bytes) result.append(Character.forDigit((b & 255) >>> 4, 16))
                .append(Character.forDigit(b & 15, 16));
        return result.toString();
    }

    static void require(boolean condition, String message) throws IOException {
        if (!condition) throw new IOException(message);
    }
}
