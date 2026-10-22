package dev.orchardpane.mobile;

import android.media.MediaCodec;
import android.media.MediaFormat;
import android.util.Log;
import android.view.Surface;

import java.io.IOException;
import java.nio.ByteBuffer;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;

/** H.264 Annex-B -> MediaCodec -> SurfaceView decoder. */
final class VideoDecoder {
    private static final String TAG = "OrchardMobile";
    private static final int MAX_QUEUE = 8;

    private final LinkedBlockingQueue<Frame> queue = new LinkedBlockingQueue<>(MAX_QUEUE);
    private final AtomicBoolean running = new AtomicBoolean(false);

    private Surface surface;
    private int streamWidth;
    private int streamHeight;
    private int fps;
    private MediaCodec codec;
    private Thread thread;
    private long decoded;

    void start(Surface surface, int width, int height, int fps) {
        stop();
        this.surface = surface;
        this.streamWidth = width;
        this.streamHeight = height;
        this.fps = fps > 0 ? fps : 30;
        running.set(true);
        thread = new Thread(this::loop, "opv-decoder");
        thread.setDaemon(true);
        thread.start();
    }

    void stop() {
        running.set(false);
        Thread current = thread;
        thread = null;
        if (current != null) {
            current.interrupt();
        }
        queue.clear();
        releaseCodec();
    }

    void submit(byte[] accessUnit, long ptsUs, boolean keyframe) {
        if (!running.get()) {
            return;
        }
        Frame frame = new Frame(accessUnit, ptsUs, keyframe);
        if (!queue.offer(frame)) {
            queue.poll();
            queue.offer(frame);
        }
    }

    private void loop() {
        while (running.get()) {
            Frame frame;
            try {
                frame = queue.poll(1, TimeUnit.SECONDS);
            } catch (InterruptedException interrupted) {
                Thread.currentThread().interrupt();
                break;
            }
            if (frame == null) {
                continue;
            }
            if (codec == null) {
                if (!frame.keyframe || !configure(frame.data)) {
                    continue;
                }
            }
            try {
                feed(frame);
                drain();
            } catch (RuntimeException error) {
                Log.w(TAG, "decoder failure", error);
                releaseCodec();
            }
        }
        releaseCodec();
    }

    private boolean configure(byte[] keyframe) {
        byte[] sps = findParameterSet(keyframe, 7);
        byte[] pps = findParameterSet(keyframe, 8);
        if (sps == null || pps == null) {
            Log.w(TAG, "keyframe without SPS/PPS");
            return false;
        }
        try {
            MediaFormat format = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC,
                    streamWidth, streamHeight);
            format.setByteBuffer("csd-0", ByteBuffer.wrap(sps));
            format.setByteBuffer("csd-1", ByteBuffer.wrap(pps));
            format.setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, 4 * 1024 * 1024);
            format.setInteger(MediaFormat.KEY_PRIORITY, 0);
            format.setInteger(MediaFormat.KEY_OPERATING_RATE, fps);
            codec = MediaCodec.createDecoderByType(MediaFormat.MIMETYPE_VIDEO_AVC);
            codec.configure(format, surface, null, 0);
            codec.start();
            decoded = 0;
            Log.i(TAG, "decoder configured " + streamWidth + "x" + streamHeight + "@" + fps
                    + " sps=" + sps.length + " pps=" + pps.length);
            return true;
        } catch (IOException | RuntimeException error) {
            Log.e(TAG, "decoder configure failed", error);
            releaseCodec();
            return false;
        }
    }

    private void feed(Frame frame) {
        int index = codec.dequeueInputBuffer(10_000);
        if (index < 0) {
            return;
        }
        ByteBuffer buffer = codec.getInputBuffer(index);
        if (buffer == null) {
            return;
        }
        buffer.clear();
        if (buffer.capacity() < frame.data.length) {
            Log.w(TAG, "access unit too large: " + frame.data.length + " > " + buffer.capacity());
            codec.queueInputBuffer(index, 0, 0, frame.ptsUs, 0);
            return;
        }
        buffer.put(frame.data);
        codec.queueInputBuffer(index, 0, frame.data.length, frame.ptsUs, 0);
    }

    private void drain() {
        MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
        while (running.get()) {
            int index = codec.dequeueOutputBuffer(info, 0);
            if (index >= 0) {
                codec.releaseOutputBuffer(index, true);
                decoded++;
                if (decoded % 30 == 0) {
                    Log.i(TAG, "decoded=" + decoded + " pts=" + info.presentationTimeUs);
                }
            } else if (index == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                MediaFormat format = codec.getOutputFormat();
                Log.i(TAG, "output format " + format.getInteger(MediaFormat.KEY_WIDTH) + "x"
                        + format.getInteger(MediaFormat.KEY_HEIGHT));
            } else if (index == MediaCodec.INFO_TRY_AGAIN_LATER) {
                break;
            } else {
                break;
            }
        }
    }

    private void releaseCodec() {
        MediaCodec current = codec;
        codec = null;
        if (current != null) {
            try {
                current.stop();
            } catch (RuntimeException ignored) {
                // Already stopped or in an error state.
            }
            try {
                current.release();
            } catch (RuntimeException ignored) {
                // Best effort.
            }
        }
    }

    private static byte[] findParameterSet(byte[] data, int wantedType) {
        int index = 0;
        while (index + 4 < data.length) {
            int start = -1;
            int header = -1;
            if (data[index] == 0 && data[index + 1] == 0 && data[index + 2] == 1) {
                start = index;
                header = index + 3;
                index += 3;
            } else if (data[index] == 0 && data[index + 1] == 0
                    && data[index + 2] == 0 && data[index + 3] == 1) {
                start = index;
                header = index + 4;
                index += 4;
            } else {
                index++;
                continue;
            }
            if (header >= data.length) {
                break;
            }
            int nalType = data[header] & 0x1F;
            int next = findNextStart(data, header + 1);
            int end = next < 0 ? data.length : next;
            while (end > header && data[end - 1] == 0) {
                end--;
            }
            if (nalType == wantedType && end > header) {
                byte[] out = new byte[4 + (end - header)];
                out[0] = 0;
                out[1] = 0;
                out[2] = 0;
                out[3] = 1;
                System.arraycopy(data, header, out, 4, end - header);
                return out;
            }
            index = end;
        }
        return null;
    }

    private static int findNextStart(byte[] data, int from) {
        for (int i = from; i + 3 < data.length; i++) {
            if (data[i] == 0 && data[i + 1] == 0
                    && (data[i + 2] == 1 || (data[i + 2] == 0 && data[i + 3] == 1))) {
                return i;
            }
        }
        return -1;
    }

    private static final class Frame {
        final byte[] data;
        final long ptsUs;
        final boolean keyframe;

        Frame(byte[] data, long ptsUs, boolean keyframe) {
            this.data = data;
            this.ptsUs = ptsUs;
            this.keyframe = keyframe;
        }
    }
}
