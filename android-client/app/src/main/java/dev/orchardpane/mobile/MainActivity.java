package dev.orchardpane.mobile;

import android.app.Activity;
import android.content.Context;
import android.graphics.Color;
import android.os.Bundle;
import android.util.Log;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.Surface;
import android.graphics.SurfaceTexture;
import android.view.TextureView;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.widget.FrameLayout;
import android.widget.TextView;

/**
 * Full-screen Android presenter for OrchardStream.
 *
 * Touch is mapped to absolute framebuffer coordinates; a hardware keyboard (or
 * adb input keyevent) is forwarded as X11 keysyms. The host address can be
 * overridden with:
 *   adb shell am start -n dev.orchardpane.mobile/.MainActivity -e host 192.168.1.5
 */
public final class MainActivity extends Activity implements StreamClient.Listener {
    private static final String TAG = "OrchardMobile";
    private static final String DEFAULT_HOST = "192.168.1.5";
    private static final int DEFAULT_PORT = 5901;

    private FrameLayout root;
    private AspectTextureView surfaceView;
    private TextView statusView;
    private Surface surface;
    private volatile boolean surfaceReady;

    private String host = DEFAULT_HOST;
    private int port = DEFAULT_PORT;
    private StreamClient client;
    private VideoDecoder decoder;
    private boolean sessionStarted;

    private volatile int streamWidth = 2560;
    private volatile int streamHeight = 1440;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        String extraHost = getIntent().getStringExtra("host");
        if (extraHost != null && !extraHost.trim().isEmpty()) {
            host = extraHost.trim();
        }

        root = new FrameLayout(this);
        root.setBackgroundColor(Color.BLACK);
        root.setFocusableInTouchMode(true);

        surfaceView = new AspectTextureView(this);
        FrameLayout.LayoutParams surfaceParams = new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT,
                Gravity.CENTER);
        root.addView(surfaceView, surfaceParams);

        statusView = new TextView(this);
        statusView.setTextColor(Color.WHITE);
        statusView.setTextSize(12f);
        statusView.setPadding(18, 12, 18, 12);
        statusView.setBackgroundColor(0x99000000);
        statusView.setText("Orchard Mobile\nconnecting to " + host + ":" + port);
        FrameLayout.LayoutParams statusParams = new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.WRAP_CONTENT,
                FrameLayout.LayoutParams.WRAP_CONTENT,
                Gravity.TOP | Gravity.START);
        statusParams.setMargins(20, 20, 20, 20);
        root.addView(statusView, statusParams);

        setContentView(root);
        hideSystemBars();
        root.requestFocus();

        surfaceView.setSurfaceTextureListener(new TextureView.SurfaceTextureListener() {
            @Override
            public void onSurfaceTextureAvailable(SurfaceTexture texture, int width, int height) {
                surface = new Surface(texture);
                surfaceReady = true;
                startSession();
            }

            @Override
            public void onSurfaceTextureSizeChanged(SurfaceTexture texture, int width, int height) {
                // TextureView scales the decoded texture to its bounds.
            }

            @Override
            public boolean onSurfaceTextureDestroyed(SurfaceTexture texture) {
                surfaceReady = false;
                stopSession();
                if (surface != null) {
                    surface.release();
                    surface = null;
                }
                return true;
            }

            @Override
            public void onSurfaceTextureUpdated(SurfaceTexture texture) {
                // Frame rendered by MediaCodec.
            }
        });

        surfaceView.setOnTouchListener((view, event) -> {
            if (client == null || streamWidth <= 0 || streamHeight <= 0) {
                return true;
            }
            int action = event.getActionMasked();
            if (action != MotionEvent.ACTION_DOWN && action != MotionEvent.ACTION_MOVE
                    && action != MotionEvent.ACTION_UP && action != MotionEvent.ACTION_CANCEL) {
                return true;
            }
            float x = Math.max(0f, Math.min(view.getWidth() - 1f, event.getX(0)));
            float y = Math.max(0f, Math.min(view.getHeight() - 1f, event.getY(0)));
            int fbX = Math.round(x / Math.max(1, view.getWidth()) * streamWidth);
            int fbY = Math.round(y / Math.max(1, view.getHeight()) * streamHeight);
            if (action == MotionEvent.ACTION_DOWN) {
                view.requestFocus();
                client.sendPointer(fbX, fbY, 1, 1);
            } else if (action == MotionEvent.ACTION_MOVE) {
                client.sendPointer(fbX, fbY, 1, 0);
            } else {
                client.sendPointer(fbX, fbY, 0, 2);
            }
            return true;
        });
    }

    private void startSession() {
        if (!surfaceReady || surface == null || sessionStarted) {
            return;
        }
        sessionStarted = true;
        decoder = new VideoDecoder();
        client = new StreamClient(host, port, this);
        client.start();
    }

    private void stopSession() {
        sessionStarted = false;
        StreamClient currentClient = client;
        VideoDecoder currentDecoder = decoder;
        client = null;
        decoder = null;
        if (currentClient != null) {
            currentClient.stop();
        }
        if (currentDecoder != null) {
            currentDecoder.stop();
        }
    }

    @Override
    public void onStatus(String status) {
        Log.i(TAG, status);
        runOnUiThread(() -> statusView.setText("Orchard Mobile\n" + status));
    }

    @Override
    public void onVideoSize(int width, int height, int fps) {
        // This callback runs on the reader thread before it consumes video
        // frames. Start the decoder synchronously so the initial keyframe
        // (which carries SPS/PPS) is not dropped while the UI thread wakes up.
        streamWidth = width;
        streamHeight = height;
        VideoDecoder currentDecoder = decoder;
        if (currentDecoder != null && surface != null) {
            currentDecoder.start(surface, width, height, fps);
        }
        StreamClient currentClient = client;
        if (currentClient != null) {
            currentClient.requestKeyframe();
        }
        runOnUiThread(() -> {
            statusView.setText("Orchard Mobile\n" + width + "x" + height + "@" + fps);
            SurfaceTexture texture = surfaceView.getSurfaceTexture();
            if (texture != null) {
                texture.setDefaultBufferSize(width, height);
            }
        });
    }

    @Override
    public void onFrame(byte[] accessUnit, long ptsUs, boolean keyframe) {
        VideoDecoder currentDecoder = decoder;
        if (currentDecoder != null) {
            currentDecoder.submit(accessUnit, ptsUs, keyframe);
        }
    }

    @Override
    public boolean dispatchKeyEvent(KeyEvent event) {
        if (client != null && (event.getAction() == KeyEvent.ACTION_DOWN
                || event.getAction() == KeyEvent.ACTION_UP)) {
            int keysym = keysymFor(event);
            if (keysym != 0) {
                client.sendKey(event.getAction() == KeyEvent.ACTION_DOWN, keysym);
                return true;
            }
        }
        return super.dispatchKeyEvent(event);
    }

    private static int keysymFor(KeyEvent event) {
        int unicode = event.getUnicodeChar(event.getMetaState());
        if (unicode > 0) {
            return unicode;
        }
        switch (event.getKeyCode()) {
            case KeyEvent.KEYCODE_ENTER:
                return 0xFF0D;
            case KeyEvent.KEYCODE_DEL:
                return 0xFF08;
            case KeyEvent.KEYCODE_FORWARD_DEL:
                return 0xFFFF;
            case KeyEvent.KEYCODE_ESCAPE:
                return 0xFF1B;
            case KeyEvent.KEYCODE_TAB:
                return 0xFF09;
            case KeyEvent.KEYCODE_SHIFT_LEFT:
            case KeyEvent.KEYCODE_SHIFT_RIGHT:
                return 0xFFE1;
            case KeyEvent.KEYCODE_CTRL_LEFT:
            case KeyEvent.KEYCODE_CTRL_RIGHT:
                return 0xFFE3;
            case KeyEvent.KEYCODE_ALT_LEFT:
            case KeyEvent.KEYCODE_ALT_RIGHT:
                return 0xFFE9;
            case KeyEvent.KEYCODE_META_LEFT:
            case KeyEvent.KEYCODE_META_RIGHT:
                return 0xFFE7;
            case KeyEvent.KEYCODE_DPAD_LEFT:
                return 0xFF51;
            case KeyEvent.KEYCODE_DPAD_UP:
                return 0xFF52;
            case KeyEvent.KEYCODE_DPAD_RIGHT:
                return 0xFF53;
            case KeyEvent.KEYCODE_DPAD_DOWN:
                return 0xFF54;
            case KeyEvent.KEYCODE_MOVE_HOME:
                return 0xFF50;
            case KeyEvent.KEYCODE_MOVE_END:
                return 0xFF57;
            case KeyEvent.KEYCODE_PAGE_UP:
                return 0xFF55;
            case KeyEvent.KEYCODE_PAGE_DOWN:
                return 0xFF56;
            default:
                if (event.getKeyCode() >= KeyEvent.KEYCODE_F1
                        && event.getKeyCode() <= KeyEvent.KEYCODE_F12) {
                    return 0xFFBE + (event.getKeyCode() - KeyEvent.KEYCODE_F1);
                }
                return 0;
        }
    }

    @Override
    protected void onResume() {
        super.onResume();
        hideSystemBars();
        if (surfaceReady && !sessionStarted) {
            startSession();
        }
    }

    @Override
    protected void onPause() {
        stopSession();
        super.onPause();
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus) {
            hideSystemBars();
        }
    }

    private void hideSystemBars() {
        WindowInsetsController controller = getWindow().getInsetsController();
        if (controller != null) {
            controller.hide(WindowInsets.Type.systemBars());
            controller.setSystemBarsBehavior(
                    WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
        }
    }

    /** 16:9 TextureView that letterboxes inside the activity. */
    private static final class AspectTextureView extends TextureView {
        AspectTextureView(Context context) {
            super(context);
            setFocusable(true);
            setFocusableInTouchMode(true);
        }

        @Override
        protected void onMeasure(int widthMeasureSpec, int heightMeasureSpec) {
            int width = MeasureSpec.getSize(widthMeasureSpec);
            int height = MeasureSpec.getSize(heightMeasureSpec);
            if (width * 9 > height * 16) {
                width = height * 16 / 9;
            } else {
                height = width * 9 / 16;
            }
            setMeasuredDimension(Math.max(1, width), Math.max(1, height));
        }
    }
}

