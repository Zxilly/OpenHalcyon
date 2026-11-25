package org.openhalcyon.replay;

import java.io.*;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.atomic.AtomicInteger;

public final class ReplayHttpServerTest {
    private static final String TOKEN = "local-test";
    private static final String AUTH = "Authorization: Bearer " + TOKEN + "\r\n";

    public static void main(String[] args) throws Exception {
        AtomicInteger puts = new AtomicInteger();
        try (ReplayHttpServer server = new ReplayHttpServer(0, TOKEN, request -> {
            if (request.method.equals("PUT")) {
                byte[] bytes = request.body.readAllBytes();
                if (bytes.length != request.length) throw new AssertionError();
                puts.incrementAndGet();
            }
            return ReplayHttpServer.Response.json(200, "{\"ok\":true}");
        })) {
            Thread listen = new Thread(() -> {
                try { server.serve(); }
                catch (IOException failure) { throw new UncheckedIOException(failure); }
            });
            listen.start();
            try {
                check(reply(server, "GET /v1/state HTTP/1.1\r\n\r\n").contains("401 Unauthorized"));
                check(reply(server, "GET /v1/state HTTP/1.1\r\n" + AUTH + "\r\n").contains("200 OK"));
                String put = "PUT /v1/staged/example HTTP/1.1\r\n" + AUTH + "Content-Length: 4\r\n";
                check(reply(server, put + "\r\nhe").contains("400 Bad Request"));
                check(puts.get() == 0);
                try (Socket upload = socket(server)) {
                    write(upload, put + "Expect: 100-continue\r\n\r\n");
                    BufferedReader reader = new BufferedReader(new InputStreamReader(upload.getInputStream(), StandardCharsets.US_ASCII));
                    check(reader.readLine().equals("HTTP/1.1 100 Continue"));
                    check(reader.readLine().isEmpty());
                    check(reply(server, "GET /v1/state HTTP/1.1\r\n" + AUTH + "\r\n").contains("200 OK"));
                    write(upload, "test");
                    check(reader.readLine().startsWith("HTTP/1.1 200"));
                }
                check(puts.get() == 1);
            } finally {
                server.close();
                listen.join(5000);
                check(!listen.isAlive());
            }
        }
        System.out.println("Loopback HTTP auth, upload, truncated body, and concurrent status checks passed.");
    }

    private static Socket socket(ReplayHttpServer server) throws IOException {
        Socket socket = new Socket("127.0.0.1", server.port());
        socket.setSoTimeout(5000);
        return socket;
    }

    private static String reply(ReplayHttpServer server, String request) throws IOException {
        try (Socket socket = socket(server)) {
            write(socket, request);
            socket.shutdownOutput();
            return new String(socket.getInputStream().readAllBytes(), StandardCharsets.US_ASCII);
        }
    }

    private static void write(Socket socket, String text) throws IOException {
        socket.getOutputStream().write(text.getBytes(StandardCharsets.US_ASCII));
    }

    private static void check(boolean ok) {
        if (!ok) throw new AssertionError();
    }
}
