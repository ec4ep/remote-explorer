package vn.cpfs.app

import android.content.Context
import android.os.Environment
import android.util.Log
import java.io.File

/** Where the app keeps the agent's configuration and state, and when the agent may run. */
object Agent {
    private const val TAG = "cpfs"

    /** The agent's state: device key, index, tokens; private to the app (no backup). */
    fun stateDir(context: Context): File = File(context.filesDir, "state")

    fun configFile(context: Context): File = File(context.filesDir, "agent.conf")

    /** The saved configuration, or null before the first setup. */
    fun config(context: Context): String? =
        configFile(context).takeIf { it.isFile }?.readText()

    /**
     * Saves [text] whole: written aside, then renamed over the old file, so a crash leaves
     * one of the two.
     */
    fun save(context: Context, text: String) {
        val target = configFile(context)
        val aside = File(context.filesDir, "agent.conf.new")
        aside.writeText(text)
        if (!aside.renameTo(target)) {
            throw IllegalStateException("could not save the configuration")
        }
    }

    /**
     * True when the agent may run: configured, and with access to all files. Without that
     * access the agent would see only some files and could take the others as deleted (I9).
     */
    fun mayRun(context: Context): Boolean =
        config(context) != null && Environment.isExternalStorageManager()

    /** Moves the agent's log lines to logcat. */
    fun pumpLogs() {
        for ((error, line) in AgentConf.logLines(Native.logs())) {
            if (error) Log.e(TAG, line) else Log.i(TAG, line)
        }
    }

    /** A `.nomedia` in the app's trash, so gallery apps do not list what was deleted. */
    fun hideTrash(config: String) {
        val trash = File(AgentConf.value(config, "home_trash") ?: return)
        val marker = File(trash, ".nomedia")
        if (trash.isDirectory && !marker.exists() && !marker.createNewFile()) {
            Log.w(TAG, "trash: no .nomedia")
        }
    }

    fun log(message: String, error: Throwable? = null) {
        Log.e(TAG, message, error)
    }
}
