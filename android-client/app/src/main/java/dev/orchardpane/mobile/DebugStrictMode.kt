package dev.orchardpane.mobile

import android.content.Context
import android.content.pm.ApplicationInfo
import android.os.StrictMode

/**
 * Enables [StrictMode] thread checks (`detectNetwork`, `detectDiskReads`,
 * `penaltyLog`) in debuggable builds (`KOTLIN-04`).
 */
internal object DebugStrictMode {
    fun install(context: Context) {
        val debuggable = (context.applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE) != 0
        if (!debuggable) return
        StrictMode.setThreadPolicy(
            StrictMode.ThreadPolicy.Builder()
                .detectNetwork()
                .detectDiskReads()
                .penaltyLog()
                .build(),
        )
    }
}
