package org.openhalcyon.replay;

import java.io.*;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.security.MessageDigest;
import java.util.zip.*;
import org.json.*;

public final class ReplayPvpTest {
    private static void frame(DataOutputStream out, float time, int opcode, byte[] body) throws IOException {
        out.writeFloat(time); out.writeInt(body.length + 2); out.writeShort(opcode); out.write(body);
    }
    private static void check(String queue, String mode, int reason, boolean accept) throws Exception {
        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        DataOutputStream data = new DataOutputStream(bytes);
        frame(data, 0, 0x03ee, new byte[0]);
        byte[] settings = new byte[101]; ByteBuffer.wrap(settings).putInt(1500);
        byte[] text = mode.getBytes(StandardCharsets.US_ASCII); System.arraycopy(text, 0, settings, 32, text.length);
        frame(data, 0, 0x03e9, settings);
        frame(data, 0, 0x041f, ByteBuffer.allocate(8).putInt(0x7c9ddf52).putInt(0).array());
        frame(data, 0, 0x041f, ByteBuffer.allocate(8).putInt(0xe674f03d).putInt(0).array());
        frame(data, 1, 0x048d, new byte[0]);
        frame(data, 1, 0x03f1, ByteBuffer.allocate(5).putInt(1).put((byte) reason).array());
        byte[] chunk = bytes.toByteArray();
        String hash = ReplayBundle.hex(MessageDigest.getInstance("SHA-256").digest(chunk));
        JSONObject meta = new JSONObject(); meta.put("version", 1); meta.put("seat", 0); meta.put("mode", queue);
        meta.put("match_uuid", "11111111-1111-1111-1111-111111111111");
        meta.put("stream_uuid", "22222222-2222-2222-2222-222222222222");
        JSONArray heroes = new JSONArray(); for (int i = 0; i < 6; i++) heroes.put(new JSONObject().put("hero", "Hero" + i).put("team", i / 3));
        meta.put("heroes", heroes); meta.put("team_points", new JSONArray().put(0).put(0));
        meta.put("winning_wire_team", 1); meta.put("terminal_tick", 20);
        meta.put("chunks", new JSONArray().put(new JSONObject().put("index", 0).put("name", "0.vgr").put("size", chunk.length).put("sha256", hash)));
        File file = Files.createTempFile("pvp-replay", ".zip").toFile();
        try {
            try (ZipOutputStream out = new ZipOutputStream(new FileOutputStream(file))) {
                out.putNextEntry(new ZipEntry("replay.json")); out.write(meta.toString().getBytes(StandardCharsets.UTF_8)); out.closeEntry();
                out.putNextEntry(new ZipEntry("0.vgr")); out.write(chunk); out.closeEntry();
            }
            boolean accepted;
            try (ZipFile zip = new ZipFile(file)) { ReplayBundle.validate(zip); accepted = true; }
            catch (IOException rejected) { accepted = false; }
            if (accepted != accept) throw new AssertionError("PvP mode or terminal validation differs");
        } finally { Files.delete(file.toPath()); }
    }
    public static void main(String[] args) throws Exception {
        check("blitz_pvp_pure", "*GameMode_Blitz_Pure*", 2, true);
        check("blitz_pvp_pure", "*GameMode_Blitz_SoloBots*", 2, false);
        check("blitz_pvp_pure", "*GameMode_Blitz_Pure*", 1, false);
        check("blitz_bots_solo", "*GameMode_Blitz_Pure*", 2, false);
        System.out.println("PvP surrender and invalid modes/reasons verified.");
    }
}
