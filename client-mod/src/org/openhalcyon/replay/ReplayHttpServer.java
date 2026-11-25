package org.openhalcyon.replay;

import java.io.*;
import java.net.*;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.util.*;
import java.util.concurrent.*;

final class ReplayHttpServer implements Closeable {
    static final int PORT = 17851;
    private static final int MAX_HEADER = 8192;
    private static final long MAX_BODY = 64L * 1024 * 1024;
    private final ServerSocket server;
    private final byte[] authorization;
    private final Handler handler;
    private final ScheduledThreadPoolExecutor deadlines = new ScheduledThreadPoolExecutor(1);
    private final ThreadPoolExecutor workers = new ThreadPoolExecutor(2, 2, 0, TimeUnit.SECONDS,
            new ArrayBlockingQueue<>(4));

    interface Handler {
        Response handle(Request request) throws Exception;
    }

    static final class Problem extends IOException {
        final int status;
        final String code;
        Problem(int status, String code) { this.status = status; this.code = code; }
    }

    static final class Request {
        final String method;
        final String path;
        final InputStream body;
        final long length;

        Request(String method, String path, InputStream body, long length) {
            this.method = method;
            this.path = path;
            this.body = body;
            this.length = length;
        }
    }

    static final class Response implements Closeable {
        final int status;
        final String type;
        final long length;
        final InputStream data;

        Response(int status, String type, long length, InputStream data) {
            this.status = status;
            this.type = type;
            this.length = length;
            this.data = data;
        }

        static Response json(int status, String value) {
            byte[] bytes = value.getBytes(StandardCharsets.UTF_8);
            return new Response(status, "application/json", bytes.length, new ByteArrayInputStream(bytes));
        }

        @Override public void close() throws IOException { data.close(); }
    }

    ReplayHttpServer(int port, String token, Handler handler) throws IOException {
        server = new ServerSocket();
        try {
            server.bind(new InetSocketAddress(InetAddress.getByName("127.0.0.1"), port), 8);
        } catch (IOException failure) {
            server.close();
            throw failure;
        }
        deadlines.setRemoveOnCancelPolicy(true);
        authorization = ("Bearer " + token).getBytes(StandardCharsets.US_ASCII);
        this.handler = handler;
    }

    int port() { return server.getLocalPort(); }

    void serve() throws IOException {
        while (!server.isClosed()) {
            Socket connection;
            try { connection = server.accept(); }
            catch (SocketException failure) {
                if (server.isClosed()) return;
                throw failure;
            }
            try { workers.execute(() -> exchange(connection)); }
            catch (RejectedExecutionException busy) { connection.close(); }
        }
    }

    private void exchange(Socket connection) {
        ScheduledFuture<?> deadline = deadlines.schedule(() -> {
            try { connection.close(); }
            catch (IOException closed) { /* Peer already disconnected. */ }
        }, 120, TimeUnit.SECONDS);
        try (Socket socket = connection) {
            socket.setSoTimeout(10_000);
            BufferedInputStream input = new BufferedInputStream(socket.getInputStream());
            OutputStream output = new BufferedOutputStream(socket.getOutputStream());
            Response response;
            try { response = parse(input, output); }
            catch (Problem failure) { response = error(failure.status, failure.code); }
            catch (SocketTimeoutException timeout) { response = error(408, "request_timeout"); }
            catch (EOFException early) { response = error(400, "incomplete_body"); }
            catch (Exception failure) { response = error(500, "operation_failed"); }
            try (Response ready = response) { write(output, ready); }
        } catch (IOException disconnected) {
            // Request or response was interrupted; staged files use an atomic publish.
        } finally {
            deadline.cancel(false);
        }
    }

    private static Response error(int status, String code) {
        return Response.json(status, "{\"error\":\"" + code + "\"}");
    }

    private Response parse(InputStream input, OutputStream output) throws Exception {
        byte[] header = readHeader(input);
        String[] lines = new String(header, StandardCharsets.US_ASCII).split("\\r\\n");
        String[] start = lines[0].split(" ", -1);
        if (start.length != 3 || !(start[2].equals("HTTP/1.1") || start[2].equals("HTTP/1.0"))
                || !start[0].matches("GET|POST|PUT|DELETE") || !start[1].matches("/[A-Za-z0-9/?=\\-]*")) {
            throw new Problem(400, "invalid_request");
        }
        Map<String, String> headers = new HashMap<>();
        for (int i = 1; i < lines.length; i++) {
            String line = lines[i];
            int colon = line.indexOf(':');
            if (colon < 1) throw new Problem(400, "invalid_header");
            String key = line.substring(0, colon).toLowerCase(Locale.ROOT);
            if (!key.matches("[a-z0-9-]+") || headers.put(key, line.substring(colon + 1).trim()) != null) {
                throw new Problem(400, "invalid_header");
            }
        }
        String token = headers.get("authorization");
        if (token == null || !MessageDigest.isEqual(authorization, token.getBytes(StandardCharsets.US_ASCII))) {
            throw new Problem(401, "authorization_required");
        }
        if (headers.containsKey("origin") || headers.containsKey("transfer-encoding")) {
            throw new Problem(400, "unsupported_header");
        }
        String size = headers.getOrDefault("content-length", "0");
        if (!size.matches("[0-9]{1,10}")) throw new Problem(400, "invalid_content_length");
        long length = Long.parseLong(size);
        if (length > MAX_BODY) throw new Problem(413, "archive_too_large");
        if ((length > 0) != start[0].equals("PUT")) throw new Problem(400, "unexpected_body_length");
        String expect = headers.get("expect");
        if (expect != null) {
            if (length == 0 || !expect.equalsIgnoreCase("100-continue")) throw new Problem(400, "unsupported_expectation");
            output.write("HTTP/1.1 100 Continue\r\n\r\n".getBytes(StandardCharsets.US_ASCII));
            output.flush();
        }
        return handler.handle(new Request(start[0], start[1], new FixedBody(input, length), length));
    }

    private static byte[] readHeader(InputStream input) throws IOException {
        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        int suffix = 0;
        final byte[] delimiter = {'\r', '\n', '\r', '\n'};
        while (bytes.size() < MAX_HEADER) {
            int value = input.read();
            if (value < 0) throw new EOFException();
            if ((value < 32 && value != '\r' && value != '\n' && value != '\t') || value > 126) {
                throw new Problem(400, "invalid_header");
            }
            bytes.write(value);
            suffix = value == delimiter[suffix] ? suffix + 1 : (value == '\r' ? 1 : 0);
            if (suffix == delimiter.length) return bytes.toByteArray();
        }
        throw new Problem(400, "header_too_large");
    }

    private static void write(OutputStream output, Response response) throws IOException {
        String reason;
        switch (response.status) {
            case 200: reason = "OK"; break;
            case 400: reason = "Bad Request"; break;
            case 401: reason = "Unauthorized"; break;
            case 404: reason = "Not Found"; break;
            case 408: reason = "Request Timeout"; break;
            case 409: reason = "Conflict"; break;
            case 413: reason = "Payload Too Large"; break;
            case 422: reason = "Unprocessable Content"; break;
            case 503: reason = "Service Unavailable"; break;
            default: reason = "Internal Server Error";
        }
        String header = "HTTP/1.1 " + response.status + " " + reason + "\r\nContent-Type: "
                + response.type + "\r\nContent-Length: " + response.length
                + "\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n";
        output.write(header.getBytes(StandardCharsets.US_ASCII));
        byte[] buffer = new byte[8192];
        long left = response.length;
        while (left > 0) {
            int count = response.data.read(buffer, 0, (int) Math.min(left, buffer.length));
            if (count < 0) throw new EOFException();
            output.write(buffer, 0, count);
            left -= count;
        }
        output.flush();
    }

    private static final class FixedBody extends InputStream {
        final InputStream input;
        long remaining;

        FixedBody(InputStream input, long remaining) {
            this.input = input;
            this.remaining = remaining;
        }

        @Override public int read() throws IOException {
            if (remaining == 0) return -1;
            int value = input.read();
            if (value < 0) throw new EOFException();
            remaining--;
            return value;
        }

        @Override public int read(byte[] bytes, int start, int length) throws IOException {
            if (length == 0) return 0;
            if (remaining == 0) return -1;
            int count = input.read(bytes, start, (int) Math.min(remaining, length));
            if (count < 0) throw new EOFException();
            remaining -= count;
            return count;
        }
    }

    @Override public void close() throws IOException {
        server.close();
        workers.shutdown();
        deadlines.shutdown();
    }
}
