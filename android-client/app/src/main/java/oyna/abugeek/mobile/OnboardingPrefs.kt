package oyna.abugeek.mobile

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.os.PowerManager
import android.provider.Settings

/**
 * Persisted onboarding, role, first-use hint, and What's New state (Task 28 §4.3).
 *
 * Cleared by [DeviceCore.forgetEverything] so "Forget everything" returns the
 * app to first run.
 */
object OnboardingPrefs {
    const val PREFS = "oyna_onboarding"
    const val ONBOARDING_VERSION = 1

    const val ROLE_SHARE = "share"
    const val ROLE_VIEW = "view"
    const val ROLE_BOTH = "both"

    const val HINT_FIRST_SESSION = "first_session"
    const val HINT_DEVICES_TIERS = "devices_tiers"

    private const val KEY_VERSION_DONE = "onboarding_version_done"
    private const val KEY_ROLE = "onboarding_role"
    private const val KEY_HINTS_SEEN = "hints_seen"
    private const val KEY_WHATS_NEW_SHOWN = "last_whats_new_shown"
    private const val KEY_STALE_KEPT = "kept_stale_keys"
    private const val KEY_PERMS_BANNER_DISMISSED = "perms_banner_dismissed"

    data class WhatsNewEntry(
        val id: String,
        val minVersion: String,
        val titleRes: Int,
        val bodyRes: Int,
    )

    /** Mirrors `docs/onboarding/steps.json` `whats_new` entries. */
    private val whatsNewEntries = listOf(
        WhatsNewEntry(
            id = "drop",
            minVersion = "x.y.0",
            titleRes = R.string.whats_new_drop_title,
            bodyRes = R.string.whats_new_drop_body,
        ),
    )

    private fun prefs(context: Context) =
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)

    fun isDone(context: Context): Boolean =
        prefs(context).getInt(KEY_VERSION_DONE, 0) >= ONBOARDING_VERSION

    fun markDone(context: Context, version: Int = ONBOARDING_VERSION) {
        prefs(context).edit().putInt(KEY_VERSION_DONE, version).apply()
    }

    fun role(context: Context): String =
        prefs(context).getString(KEY_ROLE, ROLE_BOTH) ?: ROLE_BOTH

    fun setRole(context: Context, role: String) {
        prefs(context).edit().putString(KEY_ROLE, role).apply()
    }

    fun wantsShare(context: Context): Boolean {
        val chosen = role(context)
        return chosen == ROLE_SHARE || chosen == ROLE_BOTH
    }

    fun hasSeenHint(context: Context, hintId: String): Boolean {
        val seen = prefs(context).getStringSet(KEY_HINTS_SEEN, emptySet()) ?: emptySet()
        return hintId in seen
    }

    fun markHintSeen(context: Context, hintId: String) {
        val p = prefs(context)
        val next = (p.getStringSet(KEY_HINTS_SEEN, emptySet()) ?: emptySet()).toMutableSet()
        if (next.add(hintId)) {
            p.edit().putStringSet(KEY_HINTS_SEEN, next).apply()
        }
    }

    fun pendingWhatsNew(context: Context): WhatsNewEntry? {
        if (!isDone(context)) return null
        val appVersion = runCatching {
            context.packageManager.getPackageInfo(context.packageName, 0).versionName
        }.getOrNull() ?: return null
        val parsedCurrent = parseVersion(appVersion) ?: return null
        val shown = prefs(context).getStringSet(KEY_WHATS_NEW_SHOWN, emptySet()) ?: emptySet()
        return whatsNewEntries.firstOrNull { entry ->
            if (entry.id in shown) return@firstOrNull false
            val target = parseVersion(entry.minVersion) ?: return@firstOrNull false
            compareVersions(parsedCurrent, target) >= 0
        }
    }

    fun markWhatsNewShown(context: Context, id: String) {
        val p = prefs(context)
        val next = (p.getStringSet(KEY_WHATS_NEW_SHOWN, emptySet()) ?: emptySet()).toMutableSet()
        if (next.add(id)) {
            p.edit().putStringSet(KEY_WHATS_NEW_SHOWN, next).apply()
        }
    }

    fun isStaleKept(context: Context, keyHex: String): Boolean {
        val kept = prefs(context).getStringSet(KEY_STALE_KEPT, emptySet()) ?: emptySet()
        return keyHex in kept
    }

    fun keepStaleKeys(context: Context, keysHex: Collection<String>) {
        val p = prefs(context)
        val next = (p.getStringSet(KEY_STALE_KEPT, emptySet()) ?: emptySet()).toMutableSet()
        next.addAll(keysHex)
        p.edit().putStringSet(KEY_STALE_KEPT, next).apply()
    }

    fun isNotificationsGranted(context: Context): Boolean =
        if (Build.VERSION.SDK_INT >= 33) {
            context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) ==
                PackageManager.PERMISSION_GRANTED
        } else {
            true
        }

    fun isBatteryExemptionGranted(context: Context): Boolean {
        val pm = context.getSystemService(PowerManager::class.java) ?: return true
        return pm.isIgnoringBatteryOptimizations(context.packageName)
    }

    fun isAccessibilityGranted(context: Context): Boolean =
        Settings.Secure.getString(
            context.contentResolver,
            Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES,
        )?.contains("${context.packageName}/${RemoteInputService::class.java.name}") == true

    fun hasMissingPermissions(context: Context): Boolean {
        if (!isNotificationsGranted(context)) return true
        if (wantsShare(context) && !isBatteryExemptionGranted(context)) return true
        return false
    }

    fun isPermissionsBannerDismissed(context: Context): Boolean =
        prefs(context).getBoolean(KEY_PERMS_BANNER_DISMISSED, false)

    fun setPermissionsBannerDismissed(context: Context, dismissed: Boolean) {
        prefs(context).edit().putBoolean(KEY_PERMS_BANNER_DISMISSED, dismissed).apply()
    }

    private fun parseVersion(raw: String): List<Int>? {
        val parts = raw.trim().split('.')
        if (parts.isEmpty()) return null
        val nums = parts.map { it.toIntOrNull() ?: return null }
        return nums
    }

    private fun compareVersions(a: List<Int>, b: List<Int>): Int {
        val count = maxOf(a.size, b.size)
        for (i in 0 until count) {
            val av = a.getOrElse(i) { 0 }
            val bv = b.getOrElse(i) { 0 }
            if (av != bv) return av.compareTo(bv)
        }
        return 0
    }
}
