package dev.orchardpane.mobile;

import java.io.ByteArrayOutputStream;
import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.io.EOFException;
import java.io.IOException;
import java.io.OutputStream;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.net.SocketTimeoutException;
import java.util.Arrays;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.RejectedExecutionException;
import java.util.concurrent.atomic.AtomicBoolean;

/**
 * Minimal OPV1 TCP client for the OrchardStream Windows host.
 *
 * Video is requested over TCP, which keeps the client dependency-free. The
 * host sends Annex-B H.264 access units; the Android MediaCodec decoder feeds
 * them to a Surface. Input uses the same 12-byte mouse and 6-byte key packets
 * as the desktop clients.
 */
final class StreamClient {
    interface Listener {
        void onStatus(String status);

        void onVideoSize(int width, int height, int fps);

        void onFrame(byte[] accessUnit, long ptsUs, boolean keyframe);
    }

    private static final byte[] MAGIC = {'O', 'P', 'V', '1'};
    private static final int HEADER_SIZE = 16;
    private static final int TYPE_HELLO = 1;
    private static final int TYPE_ACK = 2;
    private static final int TYPE_VIDEO = 3;
    private static final int TYPE_MOUSE = 4;
    private static final int TYPE_KEY = 5;
    private static final int TYPE_CONTROL = 6;
    private static final int CONTROL_REQUEST_KEYFRAME = 1;

    private final String host;
    private final int port;
    private final Listener listener;
    private final AtomicBoolean running = new AtomicBoolean(false);
    private final Object writeLock = new Object();
    private final ExecutorService writer = Executors.newSingleThreadExecutor(runnable -> {
        Thread thread = new Thread(runnable, "opv-writer");
        thread.setDaemon(true);
        return thread;
    });

    private volatile Socket socket;
    private volatile OutputStream output;
    private volatile boolean connected;
    private Thread readerThread;

    StreamClient(String host, int port, Listener listener) {
        this.host = host;
        this.port = port;
        this.listener = listener;
    }

    void start() {
        if (!running.compareAndSet(false, true)) {
            return;
        }
        readerThread = new Thread(this::run, "opv-reader");
        readerThread.setDaemon(true);
        readerThread.start();
    }

    void stop() {
        running.set(false);
        closeSocket();
        writer.shutdownNow();
        Thread thread = readerThread;
        if (thread != null) {
            thread.interrupt();
            readerThread = null;
        }
    }

    private void run() {
        while (running.get()) {
            try {
                Socket candidate = new Socket();
                candidate.setTcpNoDelay(true);
                candidate.connect(new InetSocketAddress(host, port), 4000);
                candidate.setSoTimeout(15000);
                socket = candidate;
                synchronized (writeLock) {
                    output = candidate.getOutputStream();
                }
                connected = true;
                listener.onStatus("connected " + host + ":" + port);
                sendHello();
                DataInputStream input = new DataInputStream(candidate.getInputStream());
                Packet reply = readPacket(input);
                if (reply.kind != TYPE_ACK || reply.payload.length < 9 || reply.payload[0] != 0) {
                    throw new IOException("host rejected hello");
                }
                int width = u16(reply.payload, 2);
                int height = u16(reply.payload, 4);
                int fps = u16(reply.payload, 6);
                String codec = reply.payload[1] == 2 ? "HEVC" : "H.264";
                String transport = reply.payload.length > 20 && reply.payload[20] != 0
                        ? "UDP media" : "TCP media";
                listener.onVideoSize(width, height, fps);
                listener.onStatus(codec + " " + width + "x" + height + "@" + fps + " " + transport);
                sendControl(CONTROL_REQUEST_KEYFRAME);
                readLoop(input);
            } catch (SocketTimeoutException timeout) {
                if (running.get()) {
                    listener.onStatus("stream timeout; reconnecting");
                }
            } catch (EOFException | java.net.SocketException closed) {
                if (running.get()) {
                    listener.onStatus("disconnected; reconnecting");
                }
            } catch (IOException error) {
                if (running.get()) {
                    listener.onStatus("error: " + error.getMessage() + "; reconnecting");
                }
            } finally {
                closeSocket();
            }
            if (!running.get()) {
                break;
            }
            try {
                Thread.sleep(1000);
            } catch (InterruptedException interrupted) {
                Thread.currentThread().interrupt();
                break;
            }
        }
    }

    private void readLoop(DataInputStream input) throws IOException {
        while (running.get()) {
            Packet packet = readPacket(input);
            if (packet.kind == TYPE_VIDEO && packet.payload.length >= 12) {
                long ptsUs = u64(packet.payload, 0);
                boolean keyframe = (packet.payload[8] & 1) != 0;
                byte[] accessUnit = Arrays.copyOfRange(packet.payload, 12, packet.payload.length);
                if (accessUnit.length > 0) {
                    listener.onFrame(accessUnit, ptsUs, keyframe);
                }
            }
        }
    }

    private void sendHello() throws IOException {
        ByteArrayOutputStream payload = new ByteArrayOutputStream(15);
        DataOutputStream data = new DataOutputStream(payload);
        data.writeShort(1);              // protocol version
        data.writeByte(1);               // H.264; widest MediaCodec support
        data.writeByte(0);               // TCP video
        data.writeShort(1280);           // requested size (host may stream native)
        data.writeShort(720);
        data.writeShort(61);             // >60 selects the DXGI path on the Windows host
        data.writeInt(4000);             // kbps
        data.writeByte(72);              // quality
        writePacket(TYPE_HELLO, payload.toByteArray());
    }

    void sendPointer(int x, int y, int buttons, int action) {
        sendPointer(x, y, buttons, action, 0, 0);
    }

    void sendPointer(int x, int y, int buttons, int action, int scrollX, int scrollY) {
        int clampedX = Math.max(0, Math.min(65535, x));
        int clampedY = Math.max(0, Math.min(65535, y));
        byte[] payload = new byte[12];
        payload[0] = (byte) (clampedX >> 8);
        payload[1] = (byte) clampedX;
        payload[2] = (byte) (clampedY >> 8);
        payload[3] = (byte) clampedY;
        payload[4] = (byte) (buttons & 0xFF);
        payload[5] = (byte) (action & 0xFF);
        payload[8] = (byte) (scrollX >> 8);
        payload[9] = (byte) scrollX;
        payload[10] = (byte) (scrollY >> 8);
        payload[11] = (byte) scrollY;
        enqueue(TYPE_MOUSE, payload);
    }

    void sendKey(boolean down, int keysym) {
        byte[] payload = new byte[6];
        payload[0] = (byte) (down ? 1 : 0);
        payload[2] = (byte) (keysym >> 24);
        payload[3] = (byte) (keysym >> 16);
        payload[4] = (byte) (keysym >> 8);
        payload[5] = (byte) keysym;
        enqueue(TYPE_KEY, payload);
    }

    private void sendControl(int command) {
        byte[] payload = new byte[5];
        payload[0] = (byte) command;
        enqueue(TYPE_CONTROL, payload);
    }

    private void enqueue(int kind, byte[] payload) {
        if (!connected) {
            return;
        }
        try {
            writer.execute(() -> {
                try {
                    writePacket(kind, payload);
                } catch (IOException error) {
                    listener.onStatus("send failed: " + error.getMessage());
                }
            });
        } catch (RejectedExecutionException ignored) {
            // Session is shutting down.
        }
    }

    void requestKeyframe() {
        sendControl(CONTROL_REQUEST_KEYFRAME);
    }

    private void writePacket(int kind, byte[] payload) throws IOException {
        synchronized (writeLock) {
            OutputStream stream = output;
            if (stream == null) {
                throw new IOException("not connected");
            }
            byte[] header = new byte[HEADER_SIZE];
            System.arraycopy(MAGIC, 0, header, 0, 4);
            header[4] = (byte) kind;
            header[5] = 0;
            header[12] = (byte) (payload.length >> 24);
            header[13] = (byte) (payload.length >> 16);
            header[14] = (byte) (payload.length >> 8);
            header[15] = (byte) payload.length;
            stream.write(header);
            stream.write(payload);
            stream.flush();
        }
    }

    private Packet readPacket(DataInputStream input) throws IOException {
        byte[] header = new byte[HEADER_SIZE];
        input.readFully(header);
        if (header[0] != MAGIC[0] || header[1] != MAGIC[1]
                || header[2] != MAGIC[2] || header[3] != MAGIC[3]) {
            throw new IOException("bad OPV1 magic");
        }
        int length = (int) u32(header, 12);
        if (length < 0 || length > 16 * 1024 * 1024) {
            throw new IOException("bad OPV1 length " + length);
        }
        byte[] payload = new byte[length];
        input.readFully(payload);
        return new Packet(header[4] & 0xFF, payload);
    }

    private void closeSocket() {
        connected = false;
        synchronized (writeLock) {
            output = null;
        }
        Socket current = socket;
        socket = null;
        if (current != null) {
            try {
                current.close();
            } catch (IOException ignored) {
                // Best effort.
            }
        }
    }

    private static int u16(byte[] bytes, int offset) {
        return ((bytes[offset] & 0xFF) << 8) | (bytes[offset + 1] & 0xFF);
    }

    private static long u32(byte[] bytes, int offset) {
        return ((long) (bytes[offset] & 0xFF) << 24)
                | ((long) (bytes[offset + 1] & 0xFF) << 16)
                | ((long) (bytes[offset + 2] & 0xFF) << 8)
                | (bytes[offset + 3] & 0xFF);
    }

    private static long u64(byte[] bytes, int offset) {
        long value = 0;
        for (int i = 0; i < 8; i++) {
            value = (value << 8) | (bytes[offset + i] & 0xFFL);
        }
        return value;
    }

    private static final class Packet {
        final int kind;
        final byte[] payload;

        Packet(int kind, byte[] payload) {
            this.kind = kind;
            this.payload = payload;
        }
    }
}
