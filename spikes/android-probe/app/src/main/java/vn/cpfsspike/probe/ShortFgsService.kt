package vn.cpfsspike.probe

import android.app.Service
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.IBinder

/** Short foreground service (type shortService, Android 14+): a bounded burst, never a resident service. */
class ShortFgsService : Service() {
    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        startForeground(44, ProbeLog.notification(this, "Short FGS running"), ServiceInfo.FOREGROUND_SERVICE_TYPE_SHORT_SERVICE)
        ProbeLog.event(this, "fgs_start")
        Thread {
            ProbeLog.event(this, "fgs_work", mapOf("net" to ProbeLog.netProbe()))
            Thread.sleep(30_000)
            ProbeLog.event(this, "fgs_done")
            stopSelf(startId)
        }.start()
        return START_NOT_STICKY
    }

    @Deprecated("Android 15 calls onTimeout(Int, Int); Android 14 calls this one")
    override fun onTimeout(startId: Int) {
        ProbeLog.event(this, "fgs_timeout")
        stopSelf(startId)
    }

    override fun onTimeout(startId: Int, fgsType: Int) {
        ProbeLog.event(this, "fgs_timeout", mapOf("type" to fgsType))
        stopSelf(startId)
    }
}
