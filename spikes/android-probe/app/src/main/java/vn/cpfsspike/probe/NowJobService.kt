package vn.cpfsspike.probe

import android.app.job.JobInfo
import android.app.job.JobParameters
import android.app.job.JobScheduler
import android.app.job.JobService
import android.content.ComponentName
import android.content.Context

/** User-initiated data transfer job ("Sync now"). Can only be scheduled while the app is visible.
 *  https://developer.android.com/develop/background-work/background-tasks/uidt */
class NowJobService : JobService() {
    override fun onStartJob(params: JobParameters): Boolean {
        setNotification(params, 43, ProbeLog.notification(this, "Sync now (UIDT)"), JOB_END_NOTIFICATION_POLICY_REMOVE)
        Thread {
            ProbeLog.event(this, "uidt_run", mapOf("net" to ProbeLog.netProbe()))
            jobFinished(params, false)
        }.start()
        return true
    }

    override fun onStopJob(params: JobParameters): Boolean {
        ProbeLog.event(this, "uidt_stopped", mapOf("reason" to params.stopReason))
        return false
    }

    companion object {
        fun schedule(ctx: Context): Int {
            val info = JobInfo.Builder(42, ComponentName(ctx, NowJobService::class.java))
                .setUserInitiated(true)
                .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY)
                .setEstimatedNetworkBytes(1024, 1024)
                .build()
            val result = ctx.getSystemService(JobScheduler::class.java).schedule(info)
            ProbeLog.event(ctx, "uidt_scheduled", mapOf("result" to result))
            return result
        }
    }
}
