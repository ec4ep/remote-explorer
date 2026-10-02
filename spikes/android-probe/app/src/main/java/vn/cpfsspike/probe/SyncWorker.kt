package vn.cpfsspike.probe

import android.content.Context
import androidx.work.Constraints
import androidx.work.ExistingPeriodicWorkPolicy
import androidx.work.NetworkType
import androidx.work.PeriodicWorkRequest
import androidx.work.WorkManager
import androidx.work.Worker
import androidx.work.WorkerParameters
import java.util.concurrent.TimeUnit

/** Periodic WorkManager runs (15 min minimum). "tick" has no constraint, "sync" needs a network like the real app. */
class SyncWorker(ctx: Context, params: WorkerParameters) : Worker(ctx, params) {
    override fun doWork(): Result {
        val kind = inputData.getString("kind") ?: "?"
        val net = if (kind == "sync") ProbeLog.netProbe() else "skipped"
        ProbeLog.event(applicationContext, "periodic_$kind", mapOf("net" to net, "attempt" to runAttemptCount))
        return Result.success()
    }

    companion object {
        fun schedule(ctx: Context) {
            val wm = WorkManager.getInstance(ctx)
            for (kind in listOf("tick", "sync")) {
                val builder = PeriodicWorkRequest.Builder(SyncWorker::class.java, 15, TimeUnit.MINUTES)
                    .setInputData(androidx.work.Data.Builder().putString("kind", kind).build())
                if (kind == "sync") {
                    builder.setConstraints(Constraints.Builder().setRequiredNetworkType(NetworkType.CONNECTED).build())
                }
                wm.enqueueUniquePeriodicWork("cpfs-probe-$kind", ExistingPeriodicWorkPolicy.UPDATE, builder.build())
            }
            ProbeLog.event(ctx, "periodic_scheduled")
        }
    }
}
