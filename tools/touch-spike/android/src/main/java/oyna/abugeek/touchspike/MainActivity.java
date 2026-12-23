package oyna.abugeek.touchspike;

import android.Manifest;
import android.app.Activity;
import android.bluetooth.BluetoothAdapter;
import android.bluetooth.BluetoothManager;
import android.bluetooth.le.AdvertiseCallback;
import android.bluetooth.le.AdvertiseData;
import android.bluetooth.le.AdvertiseSettings;
import android.bluetooth.le.BluetoothLeAdvertiser;
import android.bluetooth.le.ScanCallback;
import android.bluetooth.le.ScanFilter;
import android.bluetooth.le.ScanResult;
import android.bluetooth.le.ScanSettings;
import android.content.pm.PackageManager;
import android.graphics.Color;
import android.hardware.Sensor;
import android.hardware.SensorEvent;
import android.hardware.SensorEventListener;
import android.hardware.SensorManager;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.ParcelUuid;
import android.util.Log;
import android.view.Gravity;
import android.view.WindowManager;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;
import java.io.File;
import java.io.FileWriter;
import java.io.IOException;
import java.util.List;
import java.util.Locale;
import java.util.Random;
import java.util.UUID;

/** Throwaway test: can Oyna tell that two devices touched? See ../README.md. */
public final class MainActivity extends Activity implements SensorEventListener {
    /** Service UUID: fixed prefix, device id (4 bytes), has-motion (1), bump counter (1). */
    private static final long UUID_HIGH = 0x6F796E61544F5543L;
    private static final long UUID_LOW = 0x8000L << 48;
    private static final double JERK_MIN = 0.12; // g between two 100 Hz samples
    private static final String LISTENING = "Listening";
    private static final String IDLE = "Pick a test, or just touch the devices";

    private final Handler main = new Handler(Looper.getMainLooper());
    private final Detector detector = new Detector(true);
    private final int myId = new Random().nextInt();
    private int counter;
    private long lastBump;
    private float[] last;

    private SensorManager sensors;
    private BluetoothLeAdvertiser advertiser;
    private AdvertiseCallback advertising;
    private FileWriter file;

    private LinearLayout root;
    private TextView status, peers, prompt, result;
    private Button touchTest, falseTest;

    private String trial = "none";
    private boolean touching, hitThisRound, flash;
    private int hits;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        buildScreen();
        try {
            file = new FileWriter(new File(getFilesDir(), "touch.csv"), true);
        } catch (IOException e) {
            status.setText("Can't save the log");
        }
        log("start", String.format("%08X", myId), 1);
        sensors = getSystemService(SensorManager.class);
        sensors.registerListener(this, sensors.getDefaultSensor(Sensor.TYPE_ACCELEROMETER), 10_000, main);
        String[] wanted = {Manifest.permission.BLUETOOTH_SCAN, Manifest.permission.BLUETOOTH_ADVERTISE};
        if (checkSelfPermission(wanted[0]) == PackageManager.PERMISSION_GRANTED
                && checkSelfPermission(wanted[1]) == PackageManager.PERMISSION_GRANTED) startBluetooth();
        else requestPermissions(wanted, 1);
        refresh();
    }

    @Override
    public void onRequestPermissionsResult(int code, String[] names, int[] grants) {
        boolean allowed = grants.length > 0;
        for (int grant : grants) allowed &= grant == PackageManager.PERMISSION_GRANTED;
        if (allowed) startBluetooth();
        else status.setText("Allow Nearby devices for Touch Test in Settings");
    }

    @Override
    protected void onDestroy() {
        // The process owns the scan and the broadcast; this app has one screen.
        super.onDestroy();
        System.exit(0);
    }

    // Bluetooth

    private void startBluetooth() {
        BluetoothAdapter adapter = getSystemService(BluetoothManager.class).getAdapter();
        if (adapter == null || adapter.getBluetoothLeScanner() == null) {
            status.setText("Turn Bluetooth on");
            main.postDelayed(this::startBluetooth, 1000);
            return;
        }
        advertiser = adapter.getBluetoothLeAdvertiser();
        status.setText(advertiser == null ? "This phone can't broadcast" : LISTENING);
        // Android holds back unfiltered scans while Location is off.
        ScanFilter ours = new ScanFilter.Builder().setServiceUuid(
                new ParcelUuid(new UUID(UUID_HIGH, UUID_LOW)), new ParcelUuid(new UUID(-1L, 0xFFFFL << 48))).build();
        ScanSettings fast = new ScanSettings.Builder().setScanMode(ScanSettings.SCAN_MODE_LOW_LATENCY).build();
        adapter.getBluetoothLeScanner().startScan(List.of(ours), fast, new ScanCallback() {
            @Override
            public void onScanResult(int type, ScanResult found) {
                seen(found);
            }

            @Override
            public void onScanFailed(int error) {
                status.setText("Can't listen: error " + error);
                log("scanError", error);
            }
        });
        advertise();
    }

    private void advertise() {
        if (advertiser == null) return;
        if (advertising != null) advertiser.stopAdvertising(advertising);
        advertising = new AdvertiseCallback() {
            @Override
            public void onStartSuccess(AdvertiseSettings used) {
                log("advertising", counter);
            }

            @Override
            public void onStartFailure(int error) {
                status.setText("Can't broadcast: error " + error);
                log("advertiseError", error);
            }
        };
        UUID uuid = new UUID(UUID_HIGH, UUID_LOW | (myId & 0xffffffffL) << 16 | 1 << 8 | counter);
        advertiser.startAdvertising(
                new AdvertiseSettings.Builder()
                        .setAdvertiseMode(AdvertiseSettings.ADVERTISE_MODE_LOW_LATENCY)
                        .setTxPowerLevel(AdvertiseSettings.ADVERTISE_TX_POWER_HIGH)
                        .setConnectable(false)
                        .build(),
                new AdvertiseData.Builder().addServiceUuid(new ParcelUuid(uuid)).build(),
                advertising);
    }

    private void seen(ScanResult found) {
        if (found.getScanRecord() == null || found.getScanRecord().getServiceUuids() == null) return;
        for (ParcelUuid parcel : found.getScanRecord().getServiceUuids()) {
            UUID uuid = parcel.getUuid();
            long low = uuid.getLeastSignificantBits();
            if (uuid.getMostSignificantBits() != UUID_HIGH || low >>> 48 != 0x8000L) continue;
            int id = (int) (low >> 16);
            if (id == myId) continue;
            long now = System.currentTimeMillis();
            Detector.Peer peer = detector.peers.get(id);
            long before = peer == null ? 0 : peer.bumpAt;
            Integer match = detector.peerSeen(id, (low >> 8 & 0xff) == 1, (int) (low & 0xff), found.getRssi(), now);
            log("rssi", String.format("%08X", id), found.getRssi());
            if (peer != null && peer.bumpAt != before) log("peerBump", String.format("%08X", id));
            if (match != null) matched(match, now);
        }
    }

    // Bump

    @Override
    public void onSensorChanged(SensorEvent event) {
        float[] a = event.values.clone();
        float[] b = last;
        last = a;
        if (b == null) return;
        double jerk = Math.sqrt(Math.pow(a[0] - b[0], 2) + Math.pow(a[1] - b[1], 2) + Math.pow(a[2] - b[2], 2))
                / SensorManager.GRAVITY_EARTH;
        String text = String.format(Locale.ROOT, "%.2f", jerk);
        if (jerk > 0.04) log("jerk", text);
        long now = System.currentTimeMillis();
        if (jerk < JERK_MIN || now - lastBump <= 500) return;
        lastBump = now;
        counter = counter + 1 & 0xff;
        log("bump", text);
        advertise();
        Integer match = detector.ownBump(now);
        if (match != null) matched(match, now);
    }

    @Override
    public void onAccuracyChanged(Sensor sensor, int accuracy) {}

    private void matched(int id, long now) {
        Detector.Peer peer = detector.peers.get(id);
        long first = peer.hasMotion ? Math.min(detector.bumpAt, peer.bumpAt) : detector.bumpAt;
        log("match", String.format("%08X", id), detector.rssi(id, now), now - first);
        flash = true;
        paint();
        main.postDelayed(() -> { flash = false; paint(); }, 900);
        if (trial.equals("false") || trial.equals("touch") && touching && !hitThisRound) {
            hitThisRound = true;
            hits++;
        }
    }

    // Tests

    private void touchRound(int round) {
        touching = false;
        if (round > 10) {
            end("Noticed " + hits + " of 10 touches");
            return;
        }
        log("trial", "apart", round);
        say("Keep them apart");
        main.postDelayed(() -> {
            hitThisRound = false;
            touching = true;
            log("trial", "touch", round);
            say("TOUCH NOW\n" + round + " of 10");
            main.postDelayed(() -> touchRound(round + 1), 2500);
        }, 3000);
    }

    private void falseAlarm(int left) {
        if (left == 0) {
            end(hits + " false alarms in 60 seconds");
            return;
        }
        say("Shake, tap and move them.\nNever touch. " + left + " s");
        main.postDelayed(() -> falseAlarm(left - 1), 1000);
    }

    private void begin(String kind) {
        trial = kind;
        hits = 0;
        result.setText("");
        if (kind.equals("touch")) {
            touchRound(1);
        } else {
            log("trial", "false", 0);
            falseAlarm(60);
        }
    }

    private void end(String text) {
        log("trial", "end", hits);
        trial = "none";
        result.setText(heard().isEmpty() ? "Lost the other device. Run it again." : text);
        paint();
    }

    // Screen and log

    private void buildScreen() {
        root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setGravity(Gravity.CENTER);
        root.setPadding(48, 96, 48, 96);
        status = text(16);
        peers = text(20);
        prompt = text(30);
        result = text(22);
        touchTest = button("Test 10 touches", () -> begin("touch"));
        falseTest = button("Test false alarms (60 s)", () -> begin("false"));
        root.addView(touchTest);
        root.addView(falseTest);
        prompt.setText(IDLE);
        status.setText("Waiting for permission");
        setContentView(root);
    }

    private TextView text(int size) {
        TextView view = new TextView(this);
        view.setTextSize(size);
        view.setGravity(Gravity.CENTER);
        view.setPadding(0, 24, 0, 24);
        root.addView(view);
        return view;
    }

    private Button button(String label, Runnable action) {
        Button button = new Button(this);
        button.setText(label);
        button.setOnClickListener(v -> action.run());
        return button;
    }

    private void say(String text) {
        prompt.setText(text);
        paint();
    }

    private void paint() {
        root.setBackgroundColor(flash ? 0xFF0E7872 : touching ? 0x88FF9800 : Color.TRANSPARENT);
    }

    private void refresh() {
        String heard = heard();
        boolean idle = trial.equals("none");
        peers.setText(heard);
        // Without a partner the result means nothing.
        touchTest.setEnabled(idle && !heard.isEmpty());
        falseTest.setEnabled(idle && !heard.isEmpty());
        if (idle) {
            String now = status.getText().toString();
            prompt.setText(!now.equals(LISTENING) ? now : heard.isEmpty() ? "Open Touch Test on another device" : IDLE);
        }
        main.postDelayed(this::refresh, 250);
    }

    private String heard() {
        long now = System.currentTimeMillis();
        StringBuilder text = new StringBuilder();
        for (Integer id : detector.peers.keySet()) {
            Integer rssi = detector.rssi(id, now);
            if (rssi != null) text.append(String.format("%08X   %d dBm\n", id, rssi));
        }
        return text.toString().trim();
    }

    private void log(String event, Object... values) {
        if (file == null) return;
        StringBuilder line = new StringBuilder().append(System.currentTimeMillis()).append(',').append(event);
        for (Object value : values) line.append(',').append(value);
        try {
            file.append(line.append('\n'));
            file.flush();
        } catch (IOException e) {
            Log.w("TouchSpike", "log write failed", e);
        }
    }
}
