package oyna.abugeek.dropspike;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.Service;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.ServiceInfo;
import android.os.BatteryManager;
import android.os.IBinder;
import android.os.PowerManager;
import android.system.ErrnoException;
import android.system.Os;
import java.io.File;
import java.io.FileWriter;
import java.io.IOException;
import java.util.List;

/**
 * Keeps the Rust listener alive while the app is closed. The package name picks the idea being tested:
 * low = quiet notification; normal = normal one; wake = normal and a wake lock;
 * exempt = normal and no battery optimisation; manual = normal and Honor's own app launch setting.
 */
public final class ReceiveService extends Service {
    private static final List<String> IDEAS = List.of("dropspike", "normal", "wake", "exempt", "manual");

    @Override
    public void onCreate() {
        String idea = getPackageName().substring(getPackageName().lastIndexOf('.') + 1);
        NotificationChannel channel = new NotificationChannel("ready-" + idea, "Ready to receive",
                idea.equals("dropspike") ? NotificationManager.IMPORTANCE_LOW : NotificationManager.IMPORTANCE_DEFAULT);
        channel.setSound(null, null);
        getSystemService(NotificationManager.class).createNotificationChannel(channel);
        startForeground(1, new Notification.Builder(this, channel.getId())
                .setSmallIcon(android.R.drawable.stat_sys_download_done)
                .setContentTitle("Ready to receive").build(),
                ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE);
        if (idea.equals("wake")) {
            getSystemService(PowerManager.class)
                    .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "dropspike:ready").acquire(3 * 60 * 60 * 1000L);
        }
        try {
            Os.setenv("DROP_SPIKE_DIR", getFilesDir().getPath(), true);
            Os.setenv("DROP_SPIKE_PORT", String.valueOf(5977 + 2 * IDEAS.indexOf(idea)), true);
        } catch (ErrnoException e) {
            throw new IllegalStateException(e);
        }
        Native.start();
        // Proof that a run really was on battery with the screen off.
        IntentFilter filter = new IntentFilter(Intent.ACTION_BATTERY_CHANGED);
        filter.addAction(Intent.ACTION_SCREEN_ON);
        filter.addAction(Intent.ACTION_SCREEN_OFF);
        registerReceiver(new BroadcastReceiver() {
            private String last = "";

            @Override
            public void onReceive(Context context, Intent intent) {
                boolean on = getSystemService(PowerManager.class).isInteractive();
                boolean charging = registerReceiver(null, new IntentFilter(Intent.ACTION_BATTERY_CHANGED))
                        .getIntExtra(BatteryManager.EXTRA_PLUGGED, 0) != 0;
                String now = "STATE screen=" + (on ? "on" : "off") + " charging=" + charging;
                if (now.equals(last)) return;
                last = now;
                try (FileWriter file = new FileWriter(new File(getFilesDir(), "results.txt"), true)) {
                    file.write(System.currentTimeMillis() / 1000 + " " + now + "\n");
                } catch (IOException ignored) {
                    // Only a note for the tester.
                }
            }
        }, filter);
    }

    @Override
    public IBinder onBind(Intent intent) { return null; }
}
