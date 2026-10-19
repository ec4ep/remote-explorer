package vn.cpfs.app

import android.app.job.JobInfo
import android.app.job.JobParameters
import android.app.job.JobScheduler
import android.app.job.JobService
import android.content.ComponentName
import android.content.Context

/**
 * Sync in the background (F11, B1): a periodic job, at most every 15 minutes, later when the
 * phone dozes. Each run makes a few rounds and ends; no process stays.
 */
class SyncJob : JobService() {
    override fun onStartJob(params: JobParameters): Boolean {
        val config = Agent.config(this)
        if (config == null || !Agent.mayRun(this)) return false
        Thread({
            try {
                Native.run(config, ROUNDS, false)
            } catch (e: RuntimeException) {
                Agent.log("background sync stopped", e)
            } finally {
                Agent.pumpLogs()
                jobFinished(params, false)
            }
        }, "cpfs-job").start()
        return true
    }

    /** The system ends the window: the agent stops at once and the job comes back later. */
    override fun onStopJob(params: JobParameters): Boolean {
        Native.stop()
        return true
    }

    companion object {
        private const val JOB = 1

        /** Sync rounds per window: the second one brings what the first one asked for. */
        private const val ROUNDS = 2
        private const val PERIOD_MS = 15 * 60 * 1000L

        /** Schedules the periodic job once; it survives a reboot. */
        fun schedule(context: Context) {
            val scheduler = context.getSystemService(JobScheduler::class.java)
            if (scheduler.getPendingJob(JOB) != null) return
            val job = JobInfo.Builder(JOB, ComponentName(context, SyncJob::class.java))
                .setPeriodic(PERIOD_MS)
                .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY)
                .setPersisted(true)
                .build()
            if (scheduler.schedule(job) != JobScheduler.RESULT_SUCCESS) {
                Agent.log("background sync: not scheduled")
            }
        }
    }
}
