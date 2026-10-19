package vn.cpfs.app

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.IBinder

/**
 * The agent with its local UI while the app is in use ("Sync ngay", F11): a foreground service
 * of type dataSync, until the UI's "Thoát", the menu's stop, or the system's time limit.
 */
class SyncService : Service() {
    @Volatile
    private var worker: Thread? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val config = Agent.config(this)
        if (config == null || !Agent.mayRun(this)) {
            stopSelf()
            return START_NOT_STICKY
        }
        startForeground(NOTIFICATION, notification(), ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
        if (worker?.isAlive != true) {
            worker = Thread({ serve(config) }, "cpfs-agent").also { it.start() }
        }
        return START_NOT_STICKY
    }

    private fun serve(config: String) {
        val pump = LogPump().also { it.start() }
        try {
            Agent.hideTrash(config)
            // A background window may hold the agent: it is asked to end, then this run starts.
            for (attempt in 1..TAKE_OVER_TRIES) {
                if (Native.run(config, 0, true) != "busy") break
                Native.stop()
                Thread.sleep(PUMP_MS / 2)
            }
        } catch (e: RuntimeException) {
            Agent.log("agent stopped", e)
        } catch (e: InterruptedException) {
            Agent.log("agent not started", e)
        } finally {
            pump.finish()
            onStopped?.invoke()
            stopSelf()
        }
    }

    override fun onTimeout(startId: Int, fgsType: Int) {
        Native.stop()
        stopSelf()
    }

    override fun onDestroy() {
        Native.stop()
        super.onDestroy()
    }

    private fun notification(): Notification {
        val manager = getSystemService(NotificationManager::class.java)
        val channel = NotificationChannel(
            CHANNEL,
            getString(R.string.notify_channel),
            NotificationManager.IMPORTANCE_LOW,
        )
        manager.createNotificationChannel(channel)
        val open = PendingIntent.getActivity(
            this,
            0,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE,
        )
        return Notification.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_app)
            .setContentTitle(getString(R.string.notify_running))
            .setContentIntent(open)
            .setOngoing(true)
            .build()
    }

    /** Moves the agent's log lines to logcat every two seconds while it runs. */
    private class LogPump : Thread("cpfs-logs") {
        @Volatile
        private var running = true

        override fun run() {
            while (running) {
                Agent.pumpLogs()
                try {
                    sleep(PUMP_MS)
                } catch (e: InterruptedException) {
                    running = false
                }
            }
            Agent.pumpLogs()
        }

        fun finish() {
            running = false
            interrupt()
        }
    }

    companion object {
        /** Told when the agent's run ends, so a page of its UI does not stay open. */
        @Volatile
        var onStopped: (() -> Unit)? = null

        private const val CHANNEL = "sync"
        private const val NOTIFICATION = 1
        private const val PUMP_MS = 2_000L
        private const val TAKE_OVER_TRIES = 60

        fun start(context: Context) {
            context.startForegroundService(Intent(context, SyncService::class.java))
        }

        fun stop(context: Context) {
            Native.stop()
            context.stopService(Intent(context, SyncService::class.java))
        }
    }
}
