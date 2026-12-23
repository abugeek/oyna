package oyna.abugeek.dropspike;

import android.Manifest;
import android.app.Activity;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.os.Bundle;
import android.os.PowerManager;
import android.provider.Settings;

/**
 * Throwaway test: can this phone receive files with Oyna's own Rust code? See ../README.md.
 * Asks for what its idea needs, one question at a time, then closes itself: an app that stays on
 * screen is never frozen and would look like a pass.
 */
public final class MainActivity extends Activity {
    private int asked;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        startForegroundService(new Intent(this, ReceiveService.class));
    }

    @Override
    protected void onResume() {
        super.onResume();
        boolean notify = checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED;
        boolean exempt = !getPackageName().endsWith(".exempt")
                || getSystemService(PowerManager.class).isIgnoringBatteryOptimizations(getPackageName());
        if (asked < 1 && !notify) {
            asked = 1;
            requestPermissions(new String[] {Manifest.permission.POST_NOTIFICATIONS}, 1);
        } else if (asked < 2 && !exempt) {
            asked = 2;
            startActivity(new Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS,
                    Uri.parse("package:" + getPackageName())));
        } else {
            finish();
        }
    }
}
