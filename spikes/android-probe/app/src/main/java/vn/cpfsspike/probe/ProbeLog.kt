package vn.cpfsspike.probe

import android.app.ActivityManager
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.usage.UsageStatsManager
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.os.BatteryManager
import android.os.PowerManager
import android.os.SystemClock
import android.util.Log
import org.json.JSONObject
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.time.Instant

/** One JSON line per event in filesDir/probe.log; pulled with `adb shell run-as vn.cpfsspike.probe cat files/probe.log`. */
object ProbeLog {
    const val CHANNEL = "probe"

    private fun file(ctx: Context) = File(ctx.filesDir, "probe.log")

    fun state(ctx: Context): Map<String, Any?> {
        val pm = ctx.getSystemService(PowerManager::class.java)
        val usm = ctx.getSystemService(UsageStatsManager::class.java)
        val am = ctx.getSystemService(ActivityManager::class.java)
        val cm = ctx.getSystemService(ConnectivityManager::class.java)
        val caps = cm.getNetworkCapabilities(cm.activeNetwork)
        val battery = ctx.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        return mapOf(
            // A new pid or process start time between two events means the process was killed and restarted.
            "pid" to android.os.Process.myPid(),
            "proc_start_ms" to android.os.Process.getStartElapsedRealtime(),
            "idle" to pm.isDeviceIdleMode,
            "saver" to pm.isPowerSaveMode,
            "ignoring_battery_opt" to pm.isIgnoringBatteryOptimizations(ctx.packageName),
            "standby_bucket" to usm.appStandbyBucket,
            "bg_restricted" to am.isBackgroundRestricted,
            "net_validated" to (caps?.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED) == true),
            "battery" to battery?.getIntExtra(BatteryManager.EXTRA_LEVEL, -1),
            "plugged" to battery?.getIntExtra(BatteryManager.EXTRA_PLUGGED, -1),
        )
    }

    fun event(ctx: Context, kind: String, extra: Map<String, Any?> = emptyMap()) {
        val o = JSONObject()
        o.put("t", Instant.now().toString())
        o.put("uptime_ms", SystemClock.elapsedRealtime())
        o.put("kind", kind)
        for ((k, v) in state(ctx) + extra) o.put(k, v ?: JSONObject.NULL)
        synchronized(this) { file(ctx).appendText(o.toString() + "\n") }
        Log.i("CpfsProbe", o.toString())
    }

    fun tail(ctx: Context, n: Int): String =
        file(ctx).takeIf { it.exists() }?.readLines()?.takeLast(n)?.joinToString("\n") ?: "(empty log)"

    /** Small reachability check over the phone's own network. */
    fun netProbe(): String {
        val started = SystemClock.elapsedRealtime()
        return try {
            val c = URL("https://www.google.com/generate_204").openConnection() as HttpURLConnection
            c.connectTimeout = 10_000
            c.readTimeout = 10_000
            val code = c.responseCode
            c.disconnect()
            "HTTP $code in ${SystemClock.elapsedRealtime() - started} ms"
        } catch (e: Exception) {
            "error ${e.javaClass.simpleName}: ${e.message}"
        }
    }

    fun ensureChannel(ctx: Context) {
        ctx.getSystemService(NotificationManager::class.java)
            .createNotificationChannel(NotificationChannel(CHANNEL, "Probe", NotificationManager.IMPORTANCE_LOW))
    }

    fun notification(ctx: Context, text: String): Notification =
        Notification.Builder(ctx, CHANNEL)
            .setSmallIcon(android.R.drawable.stat_notify_sync)
            .setContentTitle("CPFS probe")
            .setContentText(text)
            .build()
}
